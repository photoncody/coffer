# Installs, updates and removes the two Windows installers, and checks that
# each stays in its own place:
#
#   pwsh scripts/test_installers.ps1 release
#
# The folder holds what build_installers.ps1 made. This installs and removes
# Coffer for real, so it only runs in CI. It needs administrator rights.
param([Parameter(Mandatory)][string]$Folder)

$ErrorActionPreference = 'Stop'
if (-not $env:CI) { throw 'this installs and removes Coffer on this PC; it only runs in CI' }

$userExe = "$env:LOCALAPPDATA\Coffer\coffer-client.exe"
$systemExe = "$env:ProgramFiles\Coffer\coffer-client.exe"
$userLink = "$([Environment]::GetFolderPath('Programs'))\Coffer.lnk"
$systemLink = "$([Environment]::GetFolderPath('CommonPrograms'))\Coffer\Coffer.lnk"
$userEntry = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Coffer'

function Assert([bool]$Ok, [string]$What) {
  if (-not $Ok) { throw "FAILED: $What" }
  Write-Host "  ok: $What"
}

function Invoke-Setup([string]$Program, [string]$Arguments) {
  $process = Start-Process $Program $Arguments -PassThru
  # Without this, ExitCode stays empty.
  $null = $process.Handle
  if (-not $process.WaitForExit(180000)) {
    $process.Kill($true)
    throw "$Program $Arguments did not finish"
  }
  if ($process.ExitCode -ne 0) { throw "$Program $Arguments stopped with $($process.ExitCode)" }
}

function Install-Msi([string]$File) { Invoke-Setup msiexec.exe "/i `"$File`" /qn /norestart" }

function Uninstall-User {
  Invoke-Setup "$env:LOCALAPPDATA\Coffer\uninstall.exe" '/S'
  # The uninstaller goes on in a copy of itself.
  foreach ($i in 1..60) {
    if (-not (Test-Path $userEntry)) { return }
    Start-Sleep -Milliseconds 500
  }
  throw 'the User installation is still registered'
}

function Get-LinkTarget([string]$Link) {
  (New-Object -ComObject WScript.Shell).CreateShortcut($Link).TargetPath
}

function Get-Installer([string]$Pattern) {
  $found = @(Get-ChildItem (Join-Path $Folder $Pattern))
  if ($found.Count -ne 1) { throw "expected one $Pattern in $Folder, found $($found.Count)" }
  $found[0].FullName
}
$user = Get-Installer '*-user-setup.exe'
$system = Get-Installer '*-system-setup.msi'

Write-Host 'User installer'
Invoke-Setup $user '/S'
Assert (Test-Path $userExe) 'the program is in the user''s AppData'
Assert ((Get-LinkTarget $userLink) -eq $userExe) 'the shortcut is the user''s own'
Assert (-not (Test-Path $systemExe)) 'nothing is in Program Files'
Assert (-not (Test-Path $systemLink)) 'other users get no shortcut'

Write-Host 'System installer, next to it'
Install-Msi $system
Assert (Test-Path $systemExe) 'the program is in Program Files'
Assert ((Get-LinkTarget $systemLink) -eq $systemExe) 'everyone''s shortcut starts that one'
Assert (Test-Path $userExe) 'the User installation is still there'

Write-Host 'The User installation updates itself'
# As the updater plugin starts it.
Invoke-Setup $user '/P /UPDATE'
Assert (Test-Path $userExe) 'the User installation is still there'
Assert (Test-Path $systemExe) 'the System installation is still there'

Write-Host 'Uninstalling'
Invoke-Setup msiexec.exe "/x `"$system`" /qn /norestart"
Assert (-not (Test-Path $systemExe)) 'the System installation is gone'
Assert (-not (Test-Path $systemLink)) 'and so is its shortcut'
Assert (Test-Path $userExe) 'the User installation is still there'
Uninstall-User
Assert (-not (Test-Path $userExe)) 'the User installation is gone'

# Up to 0.1.8, the .msi went into the AppData of a user who had the setup.exe.
Write-Host 'Updating a 0.1.8 .msi that is in a user''s AppData'
$old = Join-Path ([IO.Path]::GetTempPath()) 'coffer-0.1.8'
New-Item -ItemType Directory -Force $old | Out-Null
foreach ($name in 'Coffer_0.1.8_x64-setup.exe', 'Coffer_0.1.8_x64_en-US.msi') {
  Invoke-WebRequest "https://github.com/photoncody/coffer/releases/download/v0.1.8/$name" -OutFile "$old/$name"
}
Invoke-Setup "$old\Coffer_0.1.8_x64-setup.exe" '/S'
Install-Msi "$old\Coffer_0.1.8_x64_en-US.msi"
Assert (-not (Test-Path $systemExe)) '0.1.8 is not in Program Files'
Assert ((Get-LinkTarget $systemLink) -eq $userExe) 'everyone''s shortcut points into one user''s AppData'
Install-Msi $system
Assert (Test-Path $systemExe) 'the update moved it to Program Files'
Assert ((Get-LinkTarget $systemLink) -eq $systemExe) 'everyone''s shortcut follows'
Invoke-Setup $user '/S'
Assert (Test-Path $userExe) 'the User installer still works for that user'
Uninstall-User
Assert (Test-Path $systemExe) 'and removing it leaves the System installation alone'
Invoke-Setup msiexec.exe "/x `"$system`" /qn /norestart"
Assert (-not (Test-Path $systemExe)) 'the System installation is gone'

Write-Host 'All installer checks passed.'
