"""Smoke-test both installers with a disposable home, never the real clients."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / 'pdftrans-pro'
CLIENTS = {
    'codex': '.agents/skills',
    'claude': '.claude/skills',
    'opencode': '.config/opencode/skill',
    'dsh': '.dsh/skills',
}


def bash_path():
    if os.name == 'nt' and shutil.which('git'):
        shell = Path(shutil.which('git')).resolve().parents[1] / 'bin/bash.exe'
        if shell.is_file():
            return str(shell)
    return shutil.which('bash')


class InstallerTests(unittest.TestCase):
    def assert_installed(self, directory):
        dst = directory / 'pdftrans-pro'
        binary = 'pdftrans-pro.exe' if os.name == 'nt' else 'pdftrans-pro'
        self.assertEqual((ROOT / 'engine/target/release' / binary).read_bytes(),(dst/binary).read_bytes())
        self.assertEqual(subprocess.check_output([dst/binary,'--version'], text=True).strip(),'pdftrans-pro 2.0.0')
        for path in SOURCE.rglob('*'):
            if path.is_file() and '__pycache__' not in path.parts:
                self.assertEqual(path.read_bytes(), (dst / path.relative_to(SOURCE)).read_bytes())

    def exercise(self, shell, powershell):
        with tempfile.TemporaryDirectory(prefix='pdftrans home ') as tmp:
            home = Path(tmp).resolve()
            env = dict(os.environ, HOME=str(home), USERPROFILE=str(home))
            env.pop('DSH_HOME', None)
            if powershell:
                env['PDFTRANS_INSTALLER'] = str(ROOT / 'install.ps1')
                command = [shell, '-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-Command',
                           'if ($HOME -ne $env:USERPROFILE) { throw "Unexpected test home" }; '
                           '& $env:PDFTRANS_INSTALLER']
            else:
                command = [shell, '--noprofile', '--norc', (ROOT / 'install.sh').as_posix()]

            def install(*args, dsh_home=None):
                config = env.copy()
                if dsh_home is not None:
                    config['DSH_HOME'] = dsh_home
                result = subprocess.run([*command, *args], cwd=home, env=config, timeout=30,
                                        capture_output=True, text=True, errors='replace')
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

            dsh = ['-Tool', 'dsh'] if powershell else ['dsh']
            install(*dsh)
            self.assert_installed(home / CLIENTS['dsh'])
            self.assertFalse((home / '.agents').exists())
            install(*dsh, dsh_home='~/custom')
            self.assert_installed(home / 'custom/skills')
            checkout = ['-HarnessPath', 'checkout'] if powershell else ['checkout']
            install(*dsh, *checkout, dsh_home='ignored')
            self.assert_installed(home / 'checkout/.agents/skills')
            self.assertFalse((home / 'ignored').exists())

            for path in ('.codex', '.claude', '.config/opencode'):
                (home / path).mkdir(parents=True)
            existing = home / CLIENTS['dsh'] / 'pdftrans-pro'
            (existing / 'SKILL.md').write_text('obsolete', encoding='utf-8')
            (existing / 'local.txt').write_text('retained', encoding='utf-8')
            install(dsh_home='   ')
            for parent in CLIENTS.values():
                self.assert_installed(home / parent)
            self.assertEqual((existing / 'local.txt').read_text(encoding='utf-8'), 'retained')
            previous = list((home / '.pdftrans/backups').rglob('SKILL.md'))
            self.assertEqual(len(previous),1)
            self.assertEqual(previous[0].read_text(encoding='utf8'),'obsolete')
            install(*dsh)
            self.assertEqual(list((home / '.pdftrans/backups').rglob('SKILL.md')), previous)

    @unittest.skipUnless(shutil.which('pwsh') or shutil.which('powershell'), 'PowerShell unavailable')
    def test_powershell(self):
        self.exercise(shutil.which('pwsh') or shutil.which('powershell'), True)

    @unittest.skipUnless(bash_path(), 'Bash unavailable')
    def test_bash(self):
        self.exercise(bash_path(), False)


if __name__ == '__main__':
    unittest.main()
