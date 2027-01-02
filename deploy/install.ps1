<#
.SYNOPSIS
    memsave host script for Windows: run the Docker container, update it, remove it.

.DESCRIPTION
    Installs and drives the memsave container on a Windows host with Docker
    Desktop. The script creates its own folder under %LOCALAPPDATA%\memsave with
    a docker-compose.yml and an .env, pulls ghcr.io/northis/memsave and starts it.

    Run it with one of:
      iwr -useb https://github.com/northis/memsave/releases/latest/download/install.ps1 -OutFile install.ps1
      .\install.ps1 init
      .\install.ps1 start
      .\install.ps1 status
      .\install.ps1 update
      .\install.ps1 uninstall

.EXAMPLE
    .\install.ps1 init -Port 8790 -DataDir D:\memsave-data
.EXAMPLE
    .\install.ps1 uninstall -RemoveData
#>
[CmdletBinding()]
param(
    [Parameter(Position = 0)]
    [ValidateSet("init", "start", "stop", "restart", "status", "update", "uninstall", "help")]
    [string]$Command = "init",
    [int]$Port = 8780,
    [string]$DataDir = "",
    [string]$Tag = "latest",
    [string]$VisionApiKey = "",
    [string]$VisionModel = "",
    [string]$VisionBaseUrl = "",
    [string]$BindAddr = "",
    [switch]$RemoveData,
    [switch]$Yes
)

$ErrorActionPreference = "Stop"
$ServiceName = "memsave"
$ImageRepo = "ghcr.io/northis/memsave"

function Get-HomeDir {
    if ($env:LOCALAPPDATA) { return $env:LOCALAPPDATA }
    return (Join-Path $HOME "AppData\Local")
}

function Get-InstallDir {
    if ($env:MEMSAVE_HOME) { return $env:MEMSAVE_HOME }
    return (Join-Path (Get-HomeDir) "memsave")
}

$InstallDir = Get-InstallDir
$ComposeFile = Join-Path $InstallDir "docker-compose.yml"
$EnvFile = Join-Path $InstallDir ".env"
$StateFile = Join-Path $InstallDir "state.json"

function Write-Info { param([string]$Message) Write-Host $Message -ForegroundColor Cyan }
function Write-Warn { param([string]$Message) Write-Host $Message -ForegroundColor Yellow }
function Write-Ok { param([string]$Message) Write-Host $Message -ForegroundColor Green }

function Fail {
    param([string]$Message)
    Write-Host "error: $Message" -ForegroundColor Red
    exit 1
}

function Require-Docker {
    if (-not (Get-Command docker -ErrorAction SilentlyContinue)) {
        Fail "Docker Desktop is not installed. Install it: https://www.docker.com/products/docker-desktop/"
    }
    & docker info > $null 2>&1
    if ($LASTEXITCODE -ne 0) {
        Fail "Docker is installed but not running. Start Docker Desktop and run again."
    }
}

function Invoke-Docker {
    param([Parameter(Mandatory = $true)][string[]]$DockerArgs)
    & docker @DockerArgs
    if ($LASTEXITCODE -ne 0) {
        Fail "docker $($DockerArgs -join ' ') exited with $LASTEXITCODE"
    }
}

function Invoke-Compose {
    param([Parameter(Mandatory = $true)][string[]]$ComposeArgs)
    Invoke-Docker -DockerArgs (@("compose", "-f", $ComposeFile, "--project-directory", $InstallDir) + $ComposeArgs)
}

function Read-EnvFile {
    $values = @{}
    if (Test-Path $EnvFile) {
        foreach ($line in Get-Content $EnvFile -Encoding UTF8) {
            if ($line -match '^\s*#' -or $line -match '^\s*$') { continue }
            $parts = $line.Split("=", 2)
            if ($parts.Length -eq 2) { $values[$parts[0].Trim()] = $parts[1].Trim() }
        }
    }
    return $values
}

# Folder with the memsave.cmd wrapper and where install.ps1 is copied.
function Get-BinDir {
    return (Join-Path $InstallDir "bin")
}

# Write memsave.cmd so `memsave <command>` works from any shell.
function Install-Command {
    $binDir = Get-BinDir
    New-Item -ItemType Directory -Force -Path $binDir | Out-Null
    $script = Join-Path $InstallDir "install.ps1"
    $source = $PSCommandPath
    if ($source -and (Test-Path $source) -and ($source -ne $script)) {
        Copy-Item -Force $source $script
    }
    $wrapper = @"
@echo off
where pwsh >nul 2>nul
if %errorlevel%==0 (
    pwsh -NoProfile -ExecutionPolicy Bypass -File "$script" %*
) else (
    powershell -NoProfile -ExecutionPolicy Bypass -File "$script" %*
)
"@
    Set-Content -Path (Join-Path $binDir "memsave.cmd") -Value $wrapper -Encoding ASCII
    return $binDir
}

# Add the bin folder to the user PATH (HKCU\Environment), like other installers.
function Add-ToUserPath {
    param([string]$Dir)
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey("Environment", $true)
    if (-not $key) { return $false }
    try {
        $current = [string]$key.GetValue("Path")
        $needle = $Dir.TrimEnd('\').ToLower()
        foreach ($part in ($current -split ';')) {
            if ($part.Trim().TrimEnd('\').ToLower() -eq $needle) { return $false }
        }
        $updated = if ([string]::IsNullOrWhiteSpace($current)) { $Dir } else { "$($current.TrimEnd(';'));$Dir" }
        $key.SetValue("Path", $updated, [Microsoft.Win32.RegistryValueKind]::ExpandString)
        return $true
    } finally {
        $key.Close()
    }
}

function Remove-FromUserPath {
    param([string]$Dir)
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey("Environment", $true)
    if (-not $key) { return $false }
    try {
        $current = [string]$key.GetValue("Path")
        if (-not $current) { return $false }
        $needle = $Dir.TrimEnd('\').ToLower()
        $kept = @()
        $removed = $false
        foreach ($part in ($current -split ';')) {
            if ($part.Trim().TrimEnd('\').ToLower() -eq $needle) {
                $removed = $true
                continue
            }
            if ($part.Trim() -ne '') { $kept += $part }
        }
        if ($removed) {
            $key.SetValue("Path", ($kept -join ';'), [Microsoft.Win32.RegistryValueKind]::ExpandString)
        }
        return $removed
    } finally {
        $key.Close()
    }
}

# Tell Explorer that PATH changed, without it a new terminal keeps the old value.
function Update-Environment {
    if (-not ('MemsaveWin32' -as [type])) {
        Add-Type -Namespace Memsave -Name Win32 -MemberDefinition @"
[System.Runtime.InteropServices.DllImport("user32.dll", SetLastError = true, CharSet = System.Runtime.InteropServices.CharSet.Auto)]
public static extern System.IntPtr SendMessageTimeout(System.IntPtr hWnd, uint Msg, System.UIntPtr wParam, string lParam, uint fuFlags, uint uTimeout, out System.UIntPtr lpdwResult);
"@
    }
    $result = [System.UIntPtr]::Zero
    [Memsave.Win32]::SendMessageTimeout([System.IntPtr]0xffff, 0x001A, [System.UIntPtr]::Zero, "Environment", 2, 5000, [ref]$result) | Out-Null
}

function Write-EnvFile {
    param([hashtable]$Values)
    $lines = @(
        "# memsave settings. Paths on the host are below; inside the container /data."
        "MEMSAVE_DATA_DIR=/data"
        "HOST=0.0.0.0"
        "PORT=8780"
        "MEMSAVE_PORT=$($Values['MEMSAVE_PORT'])"
        "MEMSAVE_HOST_DATA_DIR=$($Values['MEMSAVE_HOST_DATA_DIR'])"
        "MEMSAVE_VISION_API_KEY=$($Values['MEMSAVE_VISION_API_KEY'])"
        "MEMSAVE_VISION_MODEL=$($Values['MEMSAVE_VISION_MODEL'])"
        "MEMSAVE_VISION_BASE_URL=$($Values['MEMSAVE_VISION_BASE_URL'])"
        "MEMSAVE_BIND_ADDR=$($Values['MEMSAVE_BIND_ADDR'])"
        "MEMSAVE_TAG=$($Values['MEMSAVE_TAG'])"
    )
    Set-Content -Path $EnvFile -Value $lines -Encoding UTF8
}

function Write-ComposeFile {
    $envValues = Read-EnvFile
    $dataDir = $envValues['MEMSAVE_HOST_DATA_DIR']
    if (-not $dataDir) { $dataDir = (Join-Path $InstallDir "data") }
    $dataDir = $dataDir.Replace('\', '/')
    $secretFile = (Join-Path $InstallDir "secrets\memsave_vision_api_key").Replace('\', '/')
    $hasSecret = Test-Path (Join-Path $InstallDir "secrets\memsave_vision_api_key")
    $secretsBlock = if ($hasSecret) {
        "    secrets:`n      - memsave_vision_api_key`n"
    } else { "" }
    $secretsTop = if ($hasSecret) {
        "secrets:`n  memsave_vision_api_key:`n    file: `"$secretFile`"`n"
    } else { "" }
    $content = @"
# Generated by memsave install.ps1 - edits here are overwritten on update.
services:
  memsave:
    image: $($ImageRepo):`${MEMSAVE_TAG:-latest}
    container_name: memsave
    restart: unless-stopped
    ports:
      - "127.0.0.1:`${MEMSAVE_PORT:-8780}:8780"
      - "`${MEMSAVE_BIND_ADDR:-10.77.77.21}:`${MEMSAVE_PORT:-8780}:8780"
    env_file:
      - ".env"
$secretsBlock    environment:
      # env_file has the dpapi: value; empty here so docker inspect shows nothing.
      MEMSAVE_VISION_API_KEY: ""
    volumes:
      - "$($dataDir):/data"
    logging:
      driver: json-file
      options:
        max-size: "10m"
        max-file: "3"
$($secretsTop)
"@
    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Set-Content -Path $ComposeFile -Value $content -Encoding UTF8
}

function Protect-Secret {
    param([string]$Value)
    if (-not $Value) { return "" }
    if ($Value.StartsWith("dpapi:")) { return $Value }
    Add-Type -AssemblyName System.Security
    $bytes = [System.Text.Encoding]::UTF8.GetBytes($Value)
    $protected = [System.Security.Cryptography.ProtectedData]::Protect(
        $bytes, $null, [System.Security.Cryptography.DataProtectionScope]::CurrentUser)
    return "dpapi:" + [Convert]::ToBase64String($protected)
}

function Reveal-Secret {
    param([string]$Value)
    if (-not $Value) { return "" }
    if (-not $Value.StartsWith("dpapi:")) { return $Value }
    try {
        Add-Type -AssemblyName System.Security
        $bytes = [Convert]::FromBase64String($Value.Substring(6))
        $plain = [System.Security.Cryptography.ProtectedData]::Unprotect(
            $bytes, $null, [System.Security.Cryptography.DataProtectionScope]::CurrentUser)
        return [System.Text.Encoding]::UTF8.GetString($plain)
    } catch {
        return ""
    }
}

function Write-SecretFile {
    param([string]$Plain)
    $dir = Join-Path $InstallDir "secrets"
    $file = Join-Path $dir "memsave_vision_api_key"
    if (-not $Plain) {
        if (Test-Path $file) { Remove-Item -Force $file }
        return
    }
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    # Only this user may read the plaintext copy the container mounts.
    $acl = Get-Acl $file -ErrorAction SilentlyContinue
    if (-not $acl) {
        Set-Content -Path $file -Value $Plain -Encoding ASCII -NoNewline
        $acl = Get-Acl $file
    } else {
        Set-Content -Path $file -Value $Plain -Encoding ASCII -NoNewline
    }
    $acl.SetAccessRuleProtection($true, $false)
    $current = [System.Security.Principal.WindowsIdentity]::GetCurrent().Name
    $rule = New-Object System.Security.AccessControl.FileSystemAccessRule(
        $current, "FullControl", "Allow")
    $acl.AddAccessRule($rule)
    Set-Acl -Path $file -AclObject $acl
}

function Read-SecretInput {
    param([string]$Prompt)
    $secure = Read-Host -Prompt $Prompt -AsSecureString
    $bstr = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($secure)
    try {
        return [Runtime.InteropServices.Marshal]::PtrToStringAuto($bstr)
    } finally {
        [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr)
    }
}

function Read-State {
    if (Test-Path $StateFile) {
        try { return Get-Content $StateFile -Raw -Encoding UTF8 | ConvertFrom-Json } catch { }
    }
    return $null
}

function Write-State {
    param([string]$Tag)
    $state = @{ tag = $Tag; installedAt = (Get-Date).ToUniversalTime().ToString("o") }
    $state | ConvertTo-Json | Set-Content -Path $StateFile -Encoding UTF8
}

function Test-Container {
    $id = & docker ps -a --filter "name=^/${ServiceName}$" --format "{{.Names}}" 2>$null
    return ($id -and ($id.Trim() -eq $ServiceName))
}

function Show-Ports {
    $env = Read-EnvFile
    $port = if ($env['MEMSAVE_PORT']) { $env['MEMSAVE_PORT'] } else { "8780" }
    Write-Ok "memsave is running at http://127.0.0.1:$port"
}

# Ask one setting; Enter keeps the current value.
function Read-Setting {
    param([string]$Prompt, [string]$Current)
    if ($Current) {
        $answer = Read-Host "$Prompt [$Current]"
    } else {
        $answer = Read-Host $Prompt
    }
    if ([string]::IsNullOrWhiteSpace($answer)) { return $Current }
    return $answer.Trim()
}

function Invoke-Init {
    Require-Docker
    $exists = Test-Path $EnvFile
    if (-not $Yes -and $exists) {
        $answer = Read-Host "memsave is already configured. Edit the settings? [Y/n]"
        if ($answer -match '^(n|no)$') { Write-Info "Keeping the current settings."; return }
    }

    $envValues = Read-EnvFile
    $currentPort = if ($envValues['MEMSAVE_PORT']) { $envValues['MEMSAVE_PORT'] } else { "$Port" }
    $currentData = if ($envValues['MEMSAVE_HOST_DATA_DIR']) { $envValues['MEMSAVE_HOST_DATA_DIR'] } else {
        if ($DataDir) { $DataDir } else { Join-Path $InstallDir "data" }
    }
    $currentModel = if ($envValues['MEMSAVE_VISION_MODEL']) { $envValues['MEMSAVE_VISION_MODEL'] } else { "deepseek/deepseek-v4.1-flash" }
    $currentBaseUrl = if ($envValues['MEMSAVE_VISION_BASE_URL']) { $envValues['MEMSAVE_VISION_BASE_URL'] } else { "https://openrouter.ai/api/v1" }
    $currentBind = if ($envValues['MEMSAVE_BIND_ADDR']) { $envValues['MEMSAVE_BIND_ADDR'] } else { "10.77.77.21" }
    $currentTag = if ($envValues['MEMSAVE_TAG']) { $envValues['MEMSAVE_TAG'] } else { $Tag }

    if ($Yes) {
        $finalPort = if ($Port) { "$Port" } else { $currentPort }
        $finalData = $currentData
        $finalModel = if ($VisionModel) { $VisionModel } else { $currentModel }
        $finalBaseUrl = if ($VisionBaseUrl) { $VisionBaseUrl } else { $currentBaseUrl }
        $finalBind = if ($BindAddr) { $BindAddr } else { $currentBind }
        $finalTag = $currentTag
        $typedKey = $VisionApiKey
    } else {
        Write-Info "Press Enter to keep the value shown in brackets."
        $finalPort = Read-Setting "Host port" $currentPort
        if ($finalPort -notmatch '^\d+$') { Fail "port must be a number" }
        $finalData = Read-Setting "Data directory on this computer" $currentData
        $finalModel = Read-Setting "Vision model" $currentModel
        $finalBaseUrl = Read-Setting "Vision API base URL" $currentBaseUrl
        $finalBind = Read-Setting "VPN address for sitehub (10.77.77.21)" $currentBind
        $finalTag = Read-Setting "Image tag" $currentTag
        $existingKey = Reveal-Secret $envValues['MEMSAVE_VISION_API_KEY']
        $hasKey = [bool]$existingKey
        $hint = if ($hasKey) { " [set, Enter keeps]" } else { "" }
        $typedKey = Read-SecretInput "Vision API key (not shown)$hint"
    }

    if ($typedKey) {
        # dpapi: in .env; the container never sees it, the host decrypts it into
        # the Docker secret file when the container starts.
        $envValues['MEMSAVE_VISION_API_KEY'] = Protect-Secret $typedKey
    } elseif (-not $envValues['MEMSAVE_VISION_API_KEY']) {
        $envValues['MEMSAVE_VISION_API_KEY'] = ""
    }

    $envValues['MEMSAVE_PORT'] = $finalPort
    $envValues['MEMSAVE_HOST_DATA_DIR'] = $finalData
    $envValues['MEMSAVE_VISION_MODEL'] = $finalModel
    $envValues['MEMSAVE_VISION_BASE_URL'] = $finalBaseUrl
    $envValues['MEMSAVE_BIND_ADDR'] = $finalBind
    $envValues['MEMSAVE_TAG'] = $finalTag

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    New-Item -ItemType Directory -Force -Path $finalData | Out-Null
    Write-EnvFile -Values $envValues
    Prepare-Secret -EnvValues $envValues
    Write-ComposeFile

    $binDir = Install-Command
    if (Add-ToUserPath -Dir $binDir) {
        Update-Environment
        Write-Info "Added $binDir to PATH; open a new terminal to use the memsave command."
    }

    Write-Info "Installed in $InstallDir"
    Write-Info "Data directory: $finalData"
    Write-Info "Next: memsave start"
}

# Decrypt the .env value into the Docker secret file the container mounts.
function Prepare-Secret {
    param([hashtable]$EnvValues)
    $stored = $EnvValues['MEMSAVE_VISION_API_KEY']
    if (-not $stored) {
        Write-SecretFile -Plain ""
        return
    }
    if ($stored.StartsWith("dpapi:")) {
        $plain = Reveal-Secret $stored
        if (-not $plain) {
            Write-Warn "cannot decrypt the stored vision key on this user account; enter it again with: .\install.ps1 init"
            Write-SecretFile -Plain ""
        } else {
            Write-SecretFile -Plain $plain
        }
        return
    }
    # A plain value from an older install: keep working, but store it encrypted.
    Write-SecretFile -Plain $stored
    $EnvValues['MEMSAVE_VISION_API_KEY'] = Protect-Secret $stored
    Write-EnvFile -Values $EnvValues
}

function Invoke-Start {
    Require-Docker
    if (-not (Test-Path $ComposeFile)) { Fail "not configured yet; run: .\install.ps1 init" }
    $env = Read-EnvFile
    Prepare-Secret -EnvValues $env
    Write-ComposeFile
    $tag = if ($env['MEMSAVE_TAG']) { $env['MEMSAVE_TAG'] } else { "latest" }
    Invoke-Docker -DockerArgs @("pull", "$($ImageRepo):$tag")
    Invoke-Compose -ComposeArgs @("up", "-d")
    Write-Service
    Write-Ok "memsave started"
}

function Invoke-Stop {
    Require-Docker
    Invoke-Compose -ComposeArgs @("down")
    Write-Ok "memsave stopped"
}

function Invoke-Restart {
    Require-Docker
    Invoke-Compose -ComposeArgs @("up", "-d", "--force-recreate")
    Write-Ok "memsave restarted"
}

function Invoke-Status {
    Require-Docker
    if (Test-Path $ComposeFile) {
        Invoke-Compose -ComposeArgs @("ps")
    } else {
        Write-Warn "memsave is not configured in $InstallDir"
        return
    }
    $env = Read-EnvFile
    $port = if ($env['MEMSAVE_PORT']) { $env['MEMSAVE_PORT'] } else { "8780" }
    try {
        $response = Invoke-RestMethod -Uri "http://127.0.0.1:$port/health" -TimeoutSec 3
        Write-Ok "health: $($response.status)"
    } catch {
        Write-Warn "health check failed at http://127.0.0.1:$port/health"
    }
}

function Invoke-Update {
    Require-Docker
    if (-not (Test-Path $ComposeFile)) { Fail "not configured yet; run: .\install.ps1 init" }
    $env = Read-EnvFile
    $previous = $env['MEMSAVE_TAG']
    $newTag = if ($Tag) { $Tag } else { "latest" }
    $env['MEMSAVE_TAG'] = $newTag
    Prepare-Secret -EnvValues $env
    Write-ComposeFile

    Write-Info "Pulling $($ImageRepo):$newTag"
    Invoke-Docker -DockerArgs @("pull", "$($ImageRepo):$newTag")
    Invoke-Compose -ComposeArgs @("up", "-d")
    Write-Service

    $port = if ($env['MEMSAVE_PORT']) { $env['MEMSAVE_PORT'] } else { "8780" }
    $ok = $false
    for ($i = 0; $i -lt 15; $i++) {
        Start-Sleep -Seconds 2
        try {
            $response = Invoke-RestMethod -Uri "http://127.0.0.1:$port/health" -TimeoutSec 2
            if ($response.status -eq "ok") { $ok = $true; break }
        } catch { }
    }
    if (-not $ok) {
        Write-Warn "updated container did not become healthy; rolling back to $previous"
        if ($previous) {
            $env['MEMSAVE_TAG'] = $previous
            Write-EnvFile -Values $env
            Invoke-Compose -ComposeArgs @("up", "-d")
        }
        Fail "update failed"
    }
    Write-Ok "memsave updated to $newTag"
}

function Invoke-Uninstall {
    Require-Docker
    if (-not $Yes) {
        $answer = Read-Host "Remove the memsave container and its configuration? [y/N]"
        if ($answer -notmatch '^(y|yes)$') { Write-Info "Cancelled."; return }
    }
    $env = Read-EnvFile
    $dataDir = $env['MEMSAVE_HOST_DATA_DIR']
    if (Test-Path $ComposeFile) {
        Invoke-Compose -ComposeArgs @("down")
    } else {
        & docker rm -f $ServiceName 2>$null | Out-Null
    }
    $secretDir = Join-Path $InstallDir "secrets"
    foreach ($path in @($ComposeFile, $EnvFile, $StateFile)) {
        if (Test-Path $path) { Remove-Item -Force $path }
    }
    if (Test-Path $secretDir) { Remove-Item -Recurse -Force $secretDir }
    $binDir = Get-BinDir
    if (Remove-FromUserPath -Dir $binDir) { Update-Environment }
    $scriptCopy = Join-Path $InstallDir "install.ps1"
    foreach ($path in @((Join-Path $binDir "memsave.cmd"), $scriptCopy)) {
        if (Test-Path $path) { Remove-Item -Force $path }
    }
    if ((Test-Path $binDir) -and (-not (Get-ChildItem $binDir -Force)) ) { Remove-Item -Force $binDir }
    Write-Ok "memsave removed from $InstallDir"
    if ($RemoveData) {
        if ($dataDir -and (Test-Path $dataDir)) {
            Remove-Item -Recurse -Force $dataDir
            Write-Ok "data removed from $dataDir"
        }
    } elseif ($dataDir) {
        Write-Info "Data kept at $dataDir (use -RemoveData to delete it)"
    }
}

function Write-Service {
    Write-Info "Container: $ServiceName"
    Invoke-Compose -ComposeArgs @("ps")
}

function Show-Help {
    @"
memsave host script for Windows

Usage: .\install.ps1 <command> [options]

Commands:
  init        Write docker-compose.yml and .env into %LOCALAPPDATA%\memsave
  start       Pull the image and start the container
  stop        Stop and remove the container
  restart     Recreate the container
  status      Show the container state and the health check
  update      Pull a newer image and restart; roll back on failure
  uninstall   Remove the container and its configuration
  help        Show this text

Options:
  -Port <int>            Host port (default 8780)
  -DataDir <path>        Host directory mounted as /data
  -Tag <string>          Image tag (default latest)
  -VisionApiKey <string> Vision provider key
  -VisionModel <string>  Vision model
  -VisionBaseUrl <url>   OpenAI-compatible endpoint
  -BindAddr <ip>         VPN address for sitehub
  -RemoveData            Also delete the data directory on uninstall
  -Yes                   Do not ask questions
"@ | Write-Host
}

switch ($Command) {
    "init" { Invoke-Init }
    "start" { Invoke-Start }
    "stop" { Invoke-Stop }
    "restart" { Invoke-Restart }
    "status" { Invoke-Status }
    "update" { Invoke-Update }
    "uninstall" { Invoke-Uninstall }
    "help" { Show-Help }
}
