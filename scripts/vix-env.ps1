# VIx-dev's settings for a small PC: an AMD card of 8 GB, 16 GB of RAM (README.md, "Test machine").
# Dot-sourced by play-vix.ps1. The base is `victory play`'s own list (apps\victory\src\play.rs).
$s = Get-Content (Join-Path $PSScriptRoot '..\apps\victory\src\play.rs') -Raw
$s = $s.Substring($s.IndexOf('const SETTINGS:')); $s = $s.Substring(0, $s.IndexOf('];'))
foreach ($m in [regex]::Matches($s, '(?m)^\s*\("(VICTORY_[A-Z0-9_]+)", "([^"]*)"\)')) { Set-Item "Env:$($m.Groups[1].Value)" $m.Groups[2].Value }
$env:VICTORY_LEAVE_OUT = '731a39171b568298'     # faces stay: a card with 64-lane waves
$env:VICTORY_PIPELINE_WORKERS = '4'; $env:VICTORY_PIPELINE_SLOW = '0'; $env:VICTORY_PIPELINE_LOWEST = '0'
$env:VICTORY_FRAME_INTERVAL_MS = '0'; $env:VICTORY_TITLE_FPS = '59'
# 8 GB card
$env:VICTORY_LEVELS_ON_DEMAND = 'auto'
$env:VICTORY_TEXTURE_ROOM_PERCENT = '64'        # what else the card holds comes after the textures
$env:VICTORY_POOL_SMALL = '1'                   # small textures at 4 KiB: hundreds of MB less on the card
$env:VICTORY_SAMPLED_EVICT = '1'                # textures no shader reads leave the card, others come in
# 16 GB of RAM (the memory shared with the card is half of it)
$env:VICTORY_BUFFER_POOL = 'upload'             # off by default under 24 GB: the card hangs in the opening without it
$env:VICTORY_CARD_CPU_HEAP = '1'               # over 1 GB less shared memory: the CPU's side of copies on the card is pageable
$env:VICTORY_WINDOW_KB = '256'; $env:VICTORY_WINDOW_TAILS = '1'
$env:VICTORY_COMMIT_FLOOR_MB = '2048'; $env:VICTORY_MEMORY_FLOOR_MB = '256'
$env:VICTORY_SUBMIT_DEPTH = '8'; $env:VICTORY_STAGING_MB = '192'
