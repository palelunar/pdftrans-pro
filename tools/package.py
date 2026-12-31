import zipfile,hashlib,json,tarfile,io,gzip
from pathlib import Path
out=Path('packages')
out.mkdir(exist_ok=True)
checks={}
def digest(data):return hashlib.sha256(data).hexdigest()
def package(platform,executable):
    name='pdftrans-pro'
    src=Path(name)
    files=['LICENSE','VERSION','SKILL.md','references/format.md']
    files+=['THIRD_PARTY_LICENSES.md','NOTICES.txt']
    data={f:(src/f).read_bytes() for f in files}
    assert data['VERSION'].strip()==b'2.0.0' and data['LICENSE']==(src.parent/'LICENSE').read_bytes()
    win=platform=='windows-x86_64'
    data[name+('.exe' if win else '')]=executable
    data['MANIFEST.sha256']=''.join(digest(d)+'  '+p+'\n' for p,d in sorted(data.items())).encode()
    filename=name+'-v2.0.0'+'-'+platform
    if win:
        path=out/(filename+'.zip')
        with zipfile.ZipFile(path,'w',zipfile.ZIP_DEFLATED,compresslevel=9) as z:
            for f,d in sorted(data.items()):
                ent=zipfile.ZipInfo(name+'/'+f,(2026,12,30,0,0,0))
                ent.external_attr=0o100644<<16
                ent.create_system=3
                z.writestr(ent,d,compress_type=zipfile.ZIP_DEFLATED,compresslevel=9)
        with zipfile.ZipFile(path) as z:
            assert not z.testzip() and all(z.read(name+'/'+p)==d for p,d in data.items())
    else:
        path=out/(filename+'.tar.gz')
        with path.open('wb') as sink,gzip.GzipFile(filename='',mode='wb',fileobj=sink,mtime=0) as gz,tarfile.open(fileobj=gz,mode='w|') as tar:
            for f,d in sorted(data.items()):
                ent=tarfile.TarInfo(name+'/'+f)
                ent.size=len(d);ent.mode=0o755 if f==name else 0o644
                tar.addfile(ent,io.BytesIO(d))
        with tarfile.open(path) as t:
            assert t.getmember(name+'/'+name).mode==0o755 and all(t.extractfile(name+'/'+p).read()==d for p,d in data.items())
    checks[platform]={'file':path.name,'sha':digest(path.read_bytes()),'size':path.stat().st_size}
    print(platform,checks[platform])
for platform in ('windows-x86_64','linux-x86_64','macos-arm64','macos-x86_64'):
    path=Path('native')/platform/('pdftrans-pro.exe' if platform.startswith('windows') else 'pdftrans-pro')
    payload=path.read_bytes()
    if platform=='linux-x86_64':
        from verify_elf import verify_elf_abi
        verify_elf_abi(path,True)
    elif platform.startswith('macos'):
        arch={'macos-arm64':0x100000c,'macos-x86_64':0x1000007}[platform]
        assert payload[:4]==bytes.fromhex("cffaedfe") and int.from_bytes(payload[4:8],"little")==arch
    else:
        assert payload[:2]==b'MZ'
    package(platform,payload)
(out/'SHA256SUMS.txt').write_text(''.join(x['sha']+'  '+x['file']+'\n' for x in checks.values()),encoding='utf8',newline='\n')
