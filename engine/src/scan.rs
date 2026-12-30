//! Offset-preserving scanner for a deliberately restricted set of PDF content streams.
//! Each operation is decoded from its own byte slice. We check string bytes against
//! lopdf before using any offsets. Never search for text in a re-encoded stream.
use anyhow::{Context, Result, bail, ensure};
use lopdf::{Object, content::Content};

pub type Span = [usize; 2];

#[derive(Debug)]
pub struct Token {
    pub span: Span,
    pub bytes: Vec<u8>,
    pub offsets: Vec<Span>,
    pub hex: bool,
}

impl Token {
    fn push(&mut self, value: u8, from: usize, to: usize) {
        self.bytes.push(value);
        self.offsets.push([from, to]);
    }
}

#[derive(Debug)]
pub struct Op {
    pub name: String,
    pub args: Vec<Object>,
    pub range: Span,
    pub operator: Span,
    pub strings: Vec<Token>,
}

fn space(c: u8) -> bool {
    matches!(c, 0 | 9 | 10 | 12 | 13 | 32)
}
fn boundary(c: u8) -> bool {
    space(c) || b"()<>[]{}/%".contains(&c)
}

struct Scanner<'a> {
    data: &'a [u8],
    at: usize,
}

impl Scanner<'_> {
    fn peek(&self) -> Option<u8> {
        self.data.get(self.at).copied()
    }
    fn pop(&mut self) -> Result<u8> {
        let ch = self.peek().context("unexpected end of content stream")?;
        self.at += 1;
        Ok(ch)
    }
    fn skip(&mut self) {
        while let Some(c) = self.peek() {
            if c == b'%' {
                while self.peek().is_some_and(|b| !matches!(b, b'\n' | b'\r')) {
                    self.at += 1;
                }
            } else if space(c) {
                self.at += 1;
            } else {
                break;
            }
        }
    }

    fn string(&mut self, hex: bool) -> Result<Token> {
        let mut token = Token {
            span: [self.at - 1, 0], bytes: vec![], offsets: vec![], hex,
        };
        if hex {
            let mut high = None;
            loop {
                let at = self.at;
                let c = self.pop()?;
                if c == b'>' {
                    if let Some((start, digit)) = high {
                        token.push(digit << 4, start, start + 1);
                    }
                    break;
                }
                if space(c) { continue; }
                let lo = (c as char).to_digit(16).context("bad hexadecimal string")? as u8;
                if let Some((start, hi)) = high.take() {
                    token.push(hi << 4 | lo, start, self.at);
                } else {
                    high = Some((at, lo));
                }
            }
        } else {
            let mut depth = 1;
            loop {
                let at = self.at;
                let value = match self.pop()? {
                    b'(' => { depth += 1; b'(' }
                    b')' => {
                        depth -= 1;
                        if depth == 0 { break; }
                        b')'
                    }
                    b'\r' => {
                        if self.peek() == Some(b'\n') { self.at += 1; }
                        b'\n'
                    }
                    b'\\' => match self.pop()? {
                        b'\r' => {
                            if self.peek() == Some(b'\n') { self.at += 1; }
                            continue;
                        }
                        b'\n' => continue,
                        b'n' => b'\n', b'r' => b'\r', b't' => b'\t',
                        b'b' => 8, b'f' => 12,
                        first @ b'0'..=b'7' => {
                            let mut value = first - b'0';
                            for _ in 0..2 {
                                if !matches!(self.peek(), Some(b'0'..=b'7')) { break; }
                                value = (value << 3) | (self.pop()? - b'0');
                            }
                            value
                        }
                        c => c,
                    },
                    c => c,
                };
                token.push(value, at, self.at);
            }
        }
        token.span[1] = self.at;
        Ok(token)
    }

    fn next(&mut self) -> Result<Option<Op>> {
        self.skip();
        let start = self.at;
        if self.peek().is_none() { return Ok(None); }
        let mut stack = Vec::new();
        let mut strings = vec![];
        loop {
            self.skip();
            let at = self.at;
            match self.pop()? {
                b'(' => strings.push(self.string(false)?),
                b'<' if self.peek() == Some(b'<') => { self.at += 1; stack.push(b'>'); }
                b'<' => strings.push(self.string(true)?),
                b'[' => stack.push(b']'),
                b']' => ensure!(stack.pop() == Some(b']'), "unmatched ]"),
                b'>' => ensure!(self.pop()? == b'>' && stack.pop() == Some(b'>'), "unmatched >>"),
                b'/' | b'+' | b'-' | b'.' | b'0'..=b'9' => {
                    while self.peek().is_some_and(|b| !boundary(b)) { self.at += 1; }
                }
                c => {
                    ensure!(!boundary(c), "bad delimiter at {at}");
                    while self.peek().is_some_and(|b| !boundary(b)) { self.at += 1; }
                    let word = &self.data[at..self.at];
                    if matches!(word, b"true" | b"false" | b"null") { continue; }
                    ensure!(stack.is_empty(), "operator inside an operand at {at}");
                    ensure!(word != b"BI", "inline image at {at} is outside the trace subset");
                    let mut ops = Content::decode_strict(&self.data[start..self.at])
                        .with_context(|| format!("invalid operation at {start}..{}", self.at))?.operations;
                    ensure!(ops.len() == 1, "ambiguous operation at {start}");
                    let op = ops.remove(0);
                    ensure!(op.operator.as_bytes() == word, "operator mismatch at {at}");
                    if matches!(word, b"Tj" | b"TJ" | b"'" | b"\"") {
                        let items = match (word, op.operands.as_slice()) {
                            (b"TJ", [Object::Array(items)]) => items.as_slice(),
                            (b"Tj" | b"'", [Object::String(..)]) |
                            (b"\"", [_, _, Object::String(..)]) => op.operands.as_slice(),
                            _ => bail!("invalid text operands at {start}"),
                        };
                        let decoded = items.iter().filter_map(|o| o.as_str().ok());
                        ensure!(decoded.eq(strings.iter().map(|t| t.bytes.as_slice())),
                                "decoded bytes disagree at {start}, cannot assign offsets");
                    }
                    return Ok(Some(Op { name: op.operator, args: op.operands, range: [start, self.at],
                                        operator: [at, self.at], strings }));
                }
            }
            ensure!(stack.len() < 64, "excessive operand nesting");
        }
    }
}

pub fn visit(data: &[u8], mut handle: impl FnMut(usize, Op) -> Result<()>) -> Result<usize> {
    let mut scanner = Scanner { data, at: 0 };
    let mut count = 0;
    while let Some(op) = scanner.next()? {
        let name = op.name.clone();
        let offset = op.range[0];
        handle(count, op).with_context(|| format!("operation #{count} {name} at byte {offset}"))?;
        count += 1;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaped_repeated_and_hex() -> Result<()> {
        let bytes = b"% (fake)Tj\n[(AA\\101\\(\\)\\\\) -40 <4 1 42> (A)]TJ(A)Tj";
        let mut spans = vec![];
        let n = visit(bytes, |_, op| {
            for s in op.strings {
                for [a,b] in s.offsets { spans.push(&bytes[a..b]); }
            }
            Ok(())
        })?;
        assert_eq!(n, 2);
        assert_eq!(spans, [b"A".as_slice(),b"A",b"\\101",b"\\(",b"\\)",b"\\\\",b"4 1",b"42",b"A",b"A"]);
        Ok(())
    }

    #[test]
    fn line_joins_and_odd_hex() -> Result<()> {
        let mut s = Scanner { data: b"(a\\\r\nb(c)\r\n)<A>", at: 1 };
        let token = s.string(false)?;
        assert_eq!(token.bytes, b"ab(c)\n");
        assert_eq!(token.offsets[1], [5,6]);
        s.pop()?;
        assert_eq!(s.string(true)?.bytes, [0xa0]);
        Ok(())
    }

    #[test]
    fn never_return_silent_prefix() {
        for bad in ["(ok)Tj (bad", "(ok)Tj 123", "[(a) Tj", "<G1> Tj", "BI /W 1 ID abc EI"] {
            assert!(visit(bad.as_bytes(), |_,_| Ok(())).is_err(), "{bad}");
        }
    }
}
