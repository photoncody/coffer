# Builds the client and its two Windows installers:
#
#   pwsh scripts/build_installers.ps1 release
#
# puts these in the folder:
#
#   Coffer_<version>_x64-user-setup.exe    for one user, in their AppData
#   Coffer_<version>_x64-system-setup.msi  for everyone, in Program Files
#
# The program itself stays in target/release/coffer-client.exe.
#
# The System installer has its own publisher (tauri.system.conf.json), and that
# matters. Tauri's installers find each other by publisher and name: with the
# same one, the .msi installs for everyone into the folder of whoever has the
# User one, where nobody else can start it, and the User one uninstalls the
# System one whenever it updates itself.
param([Parameter(Mandatory)][string]$Out)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$bundles = Join-Path $root 'target/release/bundle'

function Invoke-Tauri {
  npx --yes '@tauri-apps/cli@2' @args
  if ($LASTEXITCODE -ne 0) { throw "tauri $args failed" }
}

# Installers of another version may be left from an earlier build.
if (Test-Path $bundles) { Remove-Item -Recurse -Force $bundles }
New-Item -ItemType Directory -Force $Out | Out-Null
$Out = Resolve-Path $Out

Push-Location (Join-Path $root 'crates/coffer-client')
try {
  Invoke-Tauri build --ci
  Invoke-Tauri bundle --ci --config tauri.system.conf.json
} finally {
  Pop-Location
}

function Copy-Installer([string]$Pattern, [string]$From, [string]$To) {
  $found = @(Get-ChildItem (Join-Path $bundles $Pattern))
  if ($found.Count -ne 1) { throw "expected one $Pattern, found $($found.Count)" }
  if (-not $found[0].Name.EndsWith($From)) { throw "unexpected name: $($found[0].Name)" }
  $name = $found[0].Name.Substring(0, $found[0].Name.Length - $From.Length) + $To
  Copy-Item $found[0].FullName (Join-Path $Out $name)
  Write-Host "built $name"
}
Copy-Installer 'nsis/*.exe' '-setup.exe' '-user-setup.exe'
Copy-Installer 'msi/*.msi' '_en-US.msi' '-system-setup.msi'
