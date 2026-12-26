# PDFTrans Pro installer (Windows PowerShell)
# .\install.ps1                         # install into detected clients
# .\install.ps1 -Tool codex             # codex, claude, opencode or dsh
# .\install.ps1 -Tool dsh -HarnessPath C:\path\to\checkout
param(
    [ValidateSet('all', 'codex', 'claude', 'opencode', 'dsh')]
    [string]$Tool = 'all',
    [string]$HarnessPath
)

$ErrorActionPreference = 'Stop'
$DshHome = $env:DSH_HOME
if ([string]::IsNullOrWhiteSpace($DshHome)) { $DshHome = Join-Path $HOME '.dsh' }
if ($DshHome -eq '~') { $DshHome = $HOME }
elseif ($DshHome -match '^~[\\/]') { $DshHome = Join-Path $HOME $DshHome.Substring(2) }

$DshRoot = $DshHome
$DshSkills = Join-Path $DshHome 'skills'
if ($HarnessPath) {
    $DshRoot = $HarnessPath
    $DshSkills = Join-Path $HarnessPath '.agents\skills'
}

$Targets = [ordered]@{
    codex    = Join-Path $HOME '.agents\skills'
    claude   = Join-Path $HOME '.claude\skills'
    opencode = Join-Path $HOME '.config\opencode\skill'
    dsh      = $DshSkills
}
$Detected = @{
    codex    = (Test-Path -LiteralPath "$HOME\.codex" -PathType Container) -or (Test-Path -LiteralPath "$HOME\.agents" -PathType Container)
    claude   = Test-Path -LiteralPath "$HOME\.claude" -PathType Container
    opencode = Test-Path -LiteralPath "$HOME\.config\opencode" -PathType Container
    dsh      = Test-Path -LiteralPath $DshRoot -PathType Container
}

$TmpClone = $null
try {
    if ($MyInvocation.MyCommand.Path) {
        $RepoDir = Split-Path -Parent $MyInvocation.MyCommand.Path
    } else {
        $TmpClone = Join-Path $env:TEMP ('pdftrans-install-' + [guid]::NewGuid().ToString('N'))
        $RepoZip = Join-Path $TmpClone 'repo.zip'
        New-Item -ItemType Directory -Path $TmpClone | Out-Null
        Invoke-WebRequest -UseBasicParsing -Uri 'https://github.com/palelunar/pdftrans-pro/archive/refs/heads/main.zip' -OutFile $RepoZip
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [System.IO.Compression.ZipFile]::ExtractToDirectory($RepoZip, $TmpClone)
        $RepoDir = Join-Path $TmpClone 'pdftrans-pro-main'
    }
    $Source = Join-Path $RepoDir 'pdftrans-pro'
    $Files = 'SKILL.md', 'LICENSE', 'references\format.md', 'scripts\pdftrans.py', 'scripts\verify.py', 'scripts\pdfguard.py'
    foreach ($File in $Files) {
        if (-not (Test-Path -LiteralPath (Join-Path $Source $File) -PathType Leaf)) {
            throw "Incomplete skill: missing $File in $Source"
        }
    }
    $Installed = $false
    foreach ($Client in $Targets.Keys) {
        if ($Tool -ne $Client -and ($Tool -ne 'all' -or -not $Detected[$Client])) { continue }
        $Destination = Join-Path $Targets[$Client] 'pdftrans-pro'
        foreach ($Dir in 'references', 'scripts') {
            New-Item -ItemType Directory -Path (Join-Path $Destination $Dir) -Force | Out-Null
        }
        foreach ($File in $Files) {
            Copy-Item -LiteralPath (Join-Path $Source $File) -Destination (Join-Path $Destination $File) -Force
        }
        Write-Host "[install] $Client -> $Destination"
        $Installed = $true
    }
    if ($Installed) { Write-Host '[install] Done. Restart the client session to load the skill.' }
    else { Write-Warning 'No clients detected. Use -Tool codex, claude, opencode or dsh.' }
}
finally {
    if ($TmpClone -and (Test-Path -LiteralPath $TmpClone)) {
        Remove-Item -LiteralPath $TmpClone -Recurse -Force
    }
}
