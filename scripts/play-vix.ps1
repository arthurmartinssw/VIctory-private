# Plays with VIx-dev's settings (vix-env.ps1), on mouse and keyboard.
#   play-vix.ps1 -Game 'D:\dump\game_scarlett_master.exe' -Data 'D:\vix-data'
#     -Build     builds victory.exe first
#     -Preparar  translates the shaders and makes the known pipelines, and plays nothing (once per build or driver)
#     -Rapido    more frames, but the card hangs in the opening now and then (README.md, "Falhas conhecidas")
#     -Controle  a controller alone
param([Parameter(Mandatory)][string]$Game, [Parameter(Mandatory)][string]$Data, [switch]$Build, [switch]$Preparar, [switch]$Rapido, [switch]$Controle)
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot
$exe = Join-Path $repo 'target\release\victory.exe'   # the driver keeps what it compiles by this path
$Game = (Resolve-Path $Game).Path
$Data = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Data)
if ("$Data\".StartsWith("$repo\", 'OrdinalIgnoreCase')) { throw "-Data must lie outside the repository: $Data" }
if ($Build -or -not (Test-Path $exe)) {
    Push-Location $repo
    try { cargo build --release --locked -p victory } finally { Pop-Location }
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
}
. "$PSScriptRoot\vix-env.ps1"
$env:VICTORY_HOME = $Data
$env:VICTORY_CACHE_DIR = Join-Path $Data 'cache'
$env:VICTORY_DATA_DIR = Join-Path $Data 'data'
$env:VICTORY_GAME_DIR = Split-Path $Game
$env:NO_COLOR = '1'
New-Item -ItemType Directory -Force $env:VICTORY_CACHE_DIR, $env:VICTORY_DATA_DIR | Out-Null
Set-Location $repo
if ($Preparar) {
    $files = @('shaders.rpf', (Split-Path $Game -Leaf), 'XboxBvhBuilder.dll', 'amd_fidelityfx_upscaler_xbox.dll') |
        ForEach-Object { Join-Path $env:VICTORY_GAME_DIR $_ } | Where-Object { Test-Path $_ }
    & $exe shaders $files
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    & $exe warm --jobs 1    # AMD's compiler ends processes when more than one makes pipelines
    exit $LASTEXITCODE
}
if (-not $Rapido) { $env:VICTORY_SPARE_OPEN = '1' }
if (-not $Controle) { $env:VICTORY_MNK = '1' }
$env:VICTORY_D3D12_DRED = 'faults'   # a hang of the card says in the log what it read
$env:VICTORY_LOG_FILE = Join-Path $Data 'play.log'
& $exe run $Game --console series-s --execute
exit $LASTEXITCODE
