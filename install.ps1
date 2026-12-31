# pdftrans-pro v2.0.0 - one package for every supported client.
param(
    [ValidateSet('all','codex','claude','opencode','dsh')]
    [string]$Tool='all',
    [string]$HarnessPath
)
$ErrorActionPreference='Stop'
$Name='pdftrans-pro'
$Version='2.0.0'
$Asset='pdftrans-pro-v2.0.0-windows-x86_64.zip'
$Expected='d70ef40aa380b2831cd2c256f215776852b4246ddb855d7e69fafc8b80d0a5ee'
$Base='https://github.com/palelunar/pdftrans-pro/releases/download/v2.0.0'
$DshHome=$env:DSH_HOME
if ([string]::IsNullOrWhiteSpace($DshHome)) { $DshHome=Join-Path $HOME '.dsh' }
if ($DshHome -eq '~') { $DshHome=$HOME }
elseif ($DshHome -match '^~[\\/]') { $DshHome=Join-Path $HOME $DshHome.Substring(2) }
$DshSkills=Join-Path $DshHome 'skills'
if ($HarnessPath) {
    $DshHome=$HarnessPath
    $DshSkills=Join-Path $HarnessPath '.agents/skills'
} elseif ((Test-Path -LiteralPath "$DshHome/.agents/skills/$Name/SKILL.md") -and
          !(Test-Path -LiteralPath "$DshSkills/$Name/SKILL.md")) {
    $DshSkills=Join-Path $DshHome '.agents/skills'
}
$Targets=[ordered]@{
    codex="$HOME/.agents/skills"
    claude="$HOME/.claude/skills"
    opencode="$HOME/.config/opencode/skill"
    dsh=$DshSkills
}
$Detected=@{
    codex=(Test-Path -LiteralPath "$HOME/.codex" -PathType Container) -or (Test-Path -LiteralPath "$HOME/.agents" -PathType Container)
    claude=Test-Path -LiteralPath "$HOME/.claude" -PathType Container
    opencode=Test-Path -LiteralPath "$HOME/.config/opencode" -PathType Container
    dsh=Test-Path -LiteralPath $DshHome -PathType Container
}
$Files=@('LICENSE', 'references/format.md', 'THIRD_PARTY_LICENSES.md', 'NOTICES.txt', 'pdftrans-pro.exe', 'VERSION', 'SKILL.md')
$Stage=$null
$Source=$null
$Native=$null
if ($MyInvocation.MyCommand.Path) {
    $Repo=Split-Path -Parent $MyInvocation.MyCommand.Path
    $Source=Join-Path $Repo $Name
    $Native=Join-Path $Repo 'engine/target/release/pdftrans-pro.exe'
    if (!(Test-Path -LiteralPath $Native -PathType Leaf)) { $Source=$null }
}
try {
    if (!$Source) {
        $Stage=Join-Path ([IO.Path]::GetTempPath()) ("$Name-"+[guid]::NewGuid().ToString('N'))
        New-Item -ItemType Directory -Path $Stage | Out-Null
        $Zip=Join-Path $Stage $Asset
        Invoke-WebRequest -UseBasicParsing -Uri "$Base/$Asset" -OutFile $Zip
        if ((Get-FileHash -LiteralPath $Zip -Algorithm SHA256).Hash -ne $Expected) { throw 'Release checksum mismatch' }
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [IO.Compression.ZipFile]::ExtractToDirectory($Zip,$Stage)
        $Source=Join-Path $Stage $Name
        $Native=$null
    }
    $Inputs=@{}
    foreach ($File in $Files) {
        $Path=Join-Path $Source $File
        if ($Native -and $File -eq 'pdftrans-pro.exe') { $Path=$Native }
        if (!(Test-Path -LiteralPath $Path -PathType Leaf)) { throw "Missing release file $File" }
        $Inputs[$File]=$Path
    }
    if ((Get-Content -LiteralPath $Inputs['VERSION'] -Raw).Trim() -ne $Version) { throw 'Wrong release version' }
    $Installed=$false
    foreach ($Client in $Targets.Keys) {
        if ($Tool -ne $Client -and ($Tool -ne 'all' -or !$Detected[$Client])) { continue }
        $Dest=Join-Path $Targets[$Client] $Name
        $Backup=Join-Path $HOME (".pdftrans/backups/$Name/$Client-"+[guid]::NewGuid().ToString('N'))
        $Changed=@()
        foreach ($File in $Files) {
            $Target=Join-Path $Dest $File
            if (Test-Path -LiteralPath $Target) {
                $Item=Get-Item -LiteralPath $Target -Force
                if ($Item.PSIsContainer -or ($Item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw "Unsafe target $Target" }
                if ((Get-FileHash -LiteralPath $Target).Hash -eq (Get-FileHash -LiteralPath $Inputs[$File]).Hash) { continue }
                $Save=Join-Path $Backup $File
                New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Save) | Out-Null
                Copy-Item -LiteralPath $Target -Destination $Save
            }
            $Changed+=$File
        }
        if (Test-Path -LiteralPath $Backup) { Write-Host "[backup] $Backup" }
        foreach ($File in $Changed) {
            $Target=Join-Path $Dest $File
            New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Target) | Out-Null
            $Temp=$Target+'.'+[guid]::NewGuid().ToString('N')+'.tmp'
            try {
                Copy-Item -LiteralPath $Inputs[$File] -Destination $Temp
                Move-Item -LiteralPath $Temp -Destination $Target -Force
            } finally {
                if (Test-Path -LiteralPath $Temp) { Remove-Item -LiteralPath $Temp -Force }
            }
        }
        Write-Host "[install] $Client -> $Dest ($Version)"
        $Installed=$true
    }
    if (!$Installed) { Write-Warning 'No clients detected. Use -Tool codex, claude, opencode or dsh.' }
    else { Write-Host 'Restart the client session to load the skill.' }
} finally {
    if ($Stage -and (Test-Path -LiteralPath $Stage)) { Remove-Item -LiteralPath $Stage -Recurse -Force }
}
