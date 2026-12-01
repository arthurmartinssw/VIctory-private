# Plays with VIx-dev's settings (vix-env.ps1), on mouse and keyboard.
#   play-vix.ps1 -Game 'D:\dump\game_scarlett_master.exe' -Data 'D:\vix-data'
#     -Build     builds victory.exe first
#     -Prepare   translates the shaders and makes the known pipelines, and plays nothing (once per build or driver)
#     -Fast      a 960x540 scene upscaled by AMD's FSR, without motion blur (amd_fidelityfx_upscaler_dx12.dll, in VICTORY_FIDELITYFX_DIR)
#     -FrameGen  with -Fast: AMD's FSR 3 makes a frame between every two (get-amd-fsr.ps1 -To <VICTORY_FIDELITYFX_DIR> first); more delay on the controls
#     -Controller a controller alone
param([Parameter(Mandatory)][string]$Game, [Parameter(Mandatory)][string]$Data, [switch]$Build, [switch]$Prepare, [switch]$Fast, [switch]$FrameGen, [switch]$Controller)
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot
$exe = Join-Path $repo 'target\release\victory.exe'   # the driver keeps what it compiles by this path
$Game = (Resolve-Path $Game).Path
$Data = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Data)
if ("$Data\".StartsWith("$repo\", 'OrdinalIgnoreCase')) { throw "-Data must lie outside the repository: $Data" }
if ($Build -or -not (Test-Path $exe)) {
    Push-Location $repo
    try { cargo build --release --locked -p victory -p vix-record } finally { Pop-Location }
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
if ($Prepare) {
    $files = @('shaders.rpf', (Split-Path $Game -Leaf), 'XboxBvhBuilder.dll', 'amd_fidelityfx_upscaler_xbox.dll') |
        ForEach-Object { Join-Path $env:VICTORY_GAME_DIR $_ } | Where-Object { Test-Path $_ }
    & $exe shaders $files
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    & $exe warm --jobs 1    # AMD's compiler ends processes when more than one makes pipelines
    exit $LASTEXITCODE
}
if ($Fast) { $env:VICTORY_PC_FSR = '1'; $env:VICTORY_DLSS_MODE = 'performance'; $env:VICTORY_MOTION_BLUR = '0' }
if ($Fast -and $FrameGen) { $env:VICTORY_FSR_FRAMEGEN = '1'; $env:VICTORY_FRAMEGEN_X = '2' }
if (-not $Controller) { $env:VICTORY_MNK = '1' }
$env:VICTORY_D3D12_DRED = 'faults'   # a hang of the card says in the log what it read
$env:VICTORY_LOG_FILE = Join-Path $Data 'play.log'
& $exe run $Game --console series-s --execute
exit $LASTEXITCODE
