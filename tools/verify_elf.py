"""Check x86-64 ELF release targets before packaging."""
import struct
from pathlib import Path

ALLOWED_GNU_DT_NEEDED_PREFIXES = (
    "libc.so.",
    "libm.so.",
    "libgcc_s.so.",
    "libpthread.so.",
    "libdl.so.",
    "librt.so.",
    "ld-linux-x86-64.so.",
)


def verify_elf_abi(bin_path: Path, is_musl: bool) -> dict:
    """打包前直接解析 ELF64 头、PT_INTERP 与 PT_DYNAMIC/DT_NEEDED，严格拦截错 ABI 或意外动态依赖。"""
    # Packaging gates must still run under python -O and PYTHONOPTIMIZE.
    def require(condition, message):
        if not condition:
            raise AssertionError(message)

    data = bin_path.read_bytes()
    require(len(data) >= 64 and data[:4] == b"\x7fELF", f"not an ELF binary: {bin_path}")
    ei_class, ei_data = data[4], data[5]
    require(ei_class == 2, f"expected 64-bit ELF (EI_CLASS=2), got {ei_class}")
    require(ei_data == 1, f"expected little-endian ELF (EI_DATA=1), got {ei_data}")
    e_type, e_machine, _e_ver, _e_entry, e_phoff, _e_shoff, _e_flags, _e_ehsize, e_phentsize, e_phnum = (
        struct.unpack_from("<HHIQQQIHHH", data, 16)
    )
    require(e_machine == 62, f"expected x86_64 ELF (e_machine=62), got e_machine={e_machine}")
    require(e_phentsize >= 56 and e_phoff + e_phentsize * e_phnum <= len(data), "invalid ELF program header table")

    require(e_type in (2, 3) and e_phnum > 0, "expected executable ELF with program headers")
    PT_LOAD, PT_DYNAMIC, PT_INTERP = 1, 2, 3
    DT_NULL, DT_NEEDED, DT_STRTAB = 0, 1, 5

    loads = []
    pt_interp = None
    dynamic_seg = None
    for i in range(e_phnum):
        off = e_phoff + i * e_phentsize
        p_type, _p_flags, p_offset, p_vaddr, _p_paddr, p_filesz, p_memsz, _p_align = struct.unpack_from(
            "<IIQQQQQQ", data, off
        )
        require(p_offset + p_filesz <= len(data), "truncated ELF segment")
        if p_type == PT_LOAD:
            loads.append((p_vaddr, p_offset, p_filesz))
        elif p_type == PT_INTERP:
            require(pt_interp is None and p_filesz > 1 and data[p_offset+p_filesz-1] == 0,
                    "invalid or duplicate ELF interpreter")
            raw = data[p_offset : p_offset + p_filesz].split(b"\x00", 1)[0]
            pt_interp = raw.decode("utf8", errors="replace")
        elif p_type == PT_DYNAMIC:
            require(dynamic_seg is None and p_filesz > 0 and p_filesz % 16 == 0,
                    "invalid or duplicate dynamic segment")
            dynamic_seg = (p_offset, p_filesz)

    require(loads and any(size for _, _, size in loads), "ELF has no loadable content")

    def vaddr_to_offset(addr: int) -> int | None:
        for vaddr, foff, fsz in loads:
            if vaddr <= addr < vaddr + fsz:
                return foff + (addr - vaddr)
        return None

    dt_needed = []
    if dynamic_seg is not None:
        dyn_off, dyn_sz = dynamic_seg
        needed_offsets = []
        strtab_vaddr = None
        pos = dyn_off
        while pos + 16 <= dyn_off + dyn_sz and pos + 16 <= len(data):
            d_tag, d_val = struct.unpack_from("<qQ", data, pos)
            pos += 16
            if d_tag == DT_NULL:
                break
            elif d_tag == DT_NEEDED:
                needed_offsets.append(d_val)
            elif d_tag == DT_STRTAB:
                strtab_vaddr = d_val
        else:
            raise AssertionError("ELF lacks DT_NULL terminator")
        if needed_offsets:
            require(strtab_vaddr is not None, f"ELF has DT_NEEDED without DT_STRTAB: {bin_path}")
            strtab_off = vaddr_to_offset(strtab_vaddr)
            require(strtab_off is not None, f"cannot map DT_STRTAB vaddr {hex(strtab_vaddr)} in {bin_path}")
            for n_off in needed_offsets:
                start = strtab_off + n_off
                end = data.find(b"\x00", start)
                require(end != -1, f"unterminated DT_NEEDED string in {bin_path}")
                dt_needed.append(data[start:end].decode("utf8", errors="replace"))

    if is_musl:
        require(pt_interp is None and not dt_needed, f"ABI mismatch: --musl bundle requires statically linked ELF (no PT_INTERP / DT_NEEDED), "
            f"but {bin_path} has PT_INTERP={pt_interp!r}, DT_NEEDED={dt_needed!r}")
    else:
        require(pt_interp is not None and Path(pt_interp).name == "ld-linux-x86-64.so.2" and "libc.so.6" in dt_needed, f"ABI mismatch: GNU bundle requires x86_64 glibc dynamic loader PT_INTERP, "
            f"but {bin_path} has PT_INTERP={pt_interp!r}, DT_NEEDED={dt_needed!r}")
        unexpected = [
            lib for lib in dt_needed if not any(lib.startswith(prefix) and lib[len(prefix):].isdigit() for prefix in ALLOWED_GNU_DT_NEEDED_PREFIXES)
        ]
        require(not unexpected, f"ABI mismatch: unexpected non-system DT_NEEDED in GNU bundle {bin_path}: {unexpected}")

    return {
        "elf_class": "ELF64",
        "elf_machine": "EM_X86_64",
        "elf_type": e_type,
        "pt_interp": pt_interp,
        "dt_needed": dt_needed,
        "is_static": pt_interp is None and not dt_needed,
    }



if __name__=="__main__":
    import sys
    print(verify_elf_abi(Path(sys.argv[1]),is_musl="--musl" in sys.argv))
