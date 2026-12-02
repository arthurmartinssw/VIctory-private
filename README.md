# VIx-dev

**VIx-dev is a port based on VIctory, in its NVIDIA and AMD versions**, tuned for AMD cards
and modest PCs (8 GB of VRAM, 16 GB of RAM). It runs the Xbox Series executable of GTA VI
natively on Windows, without emulating the CPU, from a dump of **your own** copy of the game.

> This project is experimental: it is **not** comfortably playable yet. What works, what
> fails and the numbers measured are below. Last updated: **2026-11-30**.

## Credits: what VIx-dev is based on

Almost all of the code in this repository was written by other people. VIx-dev exists only
because of them; what this port adds is listed under
[What this port changes](#what-this-port-changes).

| Project | Role here |
|---|---|
| **[Marvisak/VIctory](https://github.com/Marvisak/VIctory)** | **the original project**, where everything starts |
| **[trustno1-coder/VIctory-NVIDIA](https://github.com/trustno1-coder/VIctory-NVIDIA)** | **the direct base** of this code (from `41adb551` on) |
| [readmet3xt-lab/foxhound](https://github.com/readmet3xt-lab/foxhound) | the version tuned on AMD that VIctory-NVIDIA was built on |
| avatarmanz/VIctory-7900XTX and Belobug/VIctory-Belobug-AMD | AMD versions whose code is in the base (their repositories could not be found on 2026-11-30) |
| [skornuta/victory-memory-stack](https://github.com/skornuta/victory-memory-stack) | texture eviction and memory savings |
| fxceless, [BlueCatsz](https://github.com/BlueCatsz/VIctory), TaynanGT, ItsMK1 and many others | parts of the base; the git history and the comments in the code say which |
| [eikkapine/victory-amd](https://github.com/eikkapine/victory-amd) | AMD settings compared with ours (`CARD_AWAKE`); no code came from it |
| [Bebrik229/VIctory-NVIDIA-Hybrid](https://github.com/Bebrik229/VIctory-NVIDIA-Hybrid) | how to leave the game's motion blur out |
| [xcl-dev/xcl](https://github.com/xcl-dev/xcl) | consulted as a reference; no code came from it |

The authors' commit history is kept. The license is [GPL-3.0](LICENSE), the same as that of
VIctory and VIctory-NVIDIA. Anyone who redistributes this must keep the license and the credits.

The project has a new name, but the program is still called `victory.exe` and its switches
`VICTORY_*`. The base's README is in
[docs/README-victory-nvidia.md](docs/README-victory-nvidia.md).

**This repository contains nothing from the game**: no executable, textures, shaders or
screenshots ([policy](docs/asset-policy.md)). Please neither ask for nor send such files.
The project is not affiliated with Rockstar Games, Take-Two, Microsoft, AMD or NVIDIA.

**Contents:** [Test machine](#test-machine) · [Current state](#current-state) ·
[How to run](#how-to-run) · [Tests](#tests) · [Known issues](#known-issues) ·
[On other machines](#on-other-machines) · [What this port changes](#what-this-port-changes) ·
[Contributing](#contributing) · [Progress log](#progress-log)

---

## Test machine

Every number in this README was measured on this machine.

| Part | Model |
|---|---|
| CPU | AMD Ryzen 5 5600GT (6 cores, 12 threads) |
| GPU | AMD Radeon RX 7600, 8 GB, on PCIe 3.0 x8 (limited by the CPU) |
| GPU driver | 32.0.32029.2010 |
| Memory | 16 GB DDR4-3200 (2 × 8 GB A-DATA) |
| Motherboard | Gigabyte B550M AORUS ELITE |
| Storage | Kingston NV3 1 TB NVMe SSD |
| Display | 1920 × 1080, 144 Hz |
| System | Windows 11 Pro, build 26300, 32 GB page file |

## Current state

**Series S** profile, a 1280 × 720 scene upscaled to the screen, ray tracing off.

| Section | Default | `-Fast` (540p + FSR) |
|---|---|---|
| Menus and start screens | 45 to 60 fps or more | 45 to 60 fps or more |
| Opening cutscene | 4 to 14 fps | 4 to 14 fps |
| Cell (prologue), standing at the window | 14 to 15.5 fps | **15 to 16.5 fps**; 14 to 15 the same evening without the new settings |
| Prison, walking (before the memory changes of 2026-11-30) | 11 to 17 fps | not measured |
| Bank robbery | not tested | played through on 2026-11-30: 4.5 to 11 fps, stutters |
| Open world: boat, swamp, camp, up to the plane | not tested | played on 2026-11-30: 12 to 18 fps; the camp, 25 minutes in, 2 to 7 fps (issue 7) |
| Device hang in the opening | **0 of 10** runs | **0 of 18** runs |

Resource use in the cell with `-Fast`: 5.7 to 5.9 GB of VRAM (Windows grants 6.2 to 6.6), 3.3
to 3.6 GB of memory shared with the card (the limit is 7.4; up to 5.4 GB right after cuts), 14 to
15 of 16 GB of system RAM (the game itself about 9), CPU at about 80%, GPU at about 70 to 90%.

For comparison, the first code used on this PC ran at 1 to 2 fps in the opening and 4.3 fps
in the cell.

| Works | Has problems | Does not work yet |
|---|---|---|
| Boot, menus, video with sound | Low-detail models in the first seconds after a cut | Ray tracing |
| Opening cutscene | Device hang in the opening (worked around) | |
| Prologue to the plane, 35 minutes without a crash | Dark interiors (no ray tracing) | |
| Mouse, keyboard and controller | | |
| On-screen resource usage | | |
| Recording videos (F6) | Frame generation (`-FrameGen`): edges break up where the game is below about 10 fps | |
| | Long sessions: the card's memory passes its limit (issue 7) | |

## How to run

### Requirements

- Windows 11 (for Windows 10, see the [base's README](docs/README-victory-nvidia.md)).
- A DirectX 12 card with shader model 6.6. The settings here are made for 8 GB of VRAM.
- 16 GB of RAM **and a page file**: 32 GB on the test machine. Without it the game closes
  while loading the world.
- An SSD with about 20 GB free besides the game. AMD's driver keeps about 7 GB of shaders in
  `%LOCALAPPDATA%\AMD\DxcCache`, on drive C.
- A dump of **your own** game, Xbox Series version 1.0.2.1, with `game_scarlett_master.exe`.
- [Rust](https://rustup.rs) and the
  [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/)
  with "Desktop development with C++".

### 1. Download and build

```powershell
git clone https://github.com/arthurmartinssw/VIx-dev
cd VIx-dev
cargo build --release --locked -p victory -p vix-record
```

### 2. Prepare shaders and pipelines (once per build or driver)

```powershell
powershell -ExecutionPolicy Bypass -File scripts\play-vix.ps1 -Game 'D:\dump\game_scarlett_master.exe' -Data 'D:\vix-data' -Prepare
```

Replace `D:\dump` with your game's folder and `D:\vix-data` with a folder **outside** the
repository (shaders, saves and logs are kept there).

Do this **twice**: the first time translates the shaders. Then start the game (step 3), let
it load into the world and close it, which is when it reports the pipelines it uses. The
second time compiles them; here there were 88,560. If it stops halfway, run it again: it
goes on from there.

### 3. Play

```powershell
powershell -ExecutionPolicy Bypass -File scripts\play-vix.ps1 -Game 'D:\dump\game_scarlett_master.exe' -Data 'D:\vix-data'
```

| Option | What it does |
|---|---|
| (none) | mouse and keyboard, 1280 × 720 scene |
| `-Fast` | 960 × 540 scene upscaled by AMD's FSR, without motion blur: 1 to 2 fps more, a softer picture |
| `-Fast -FrameGen` | AMD's FSR 3 also makes a frame between every two; see below |
| `-Controller` | controller only |
| `-Build` | builds first |

`-Fast` needs AMD's `amd_fidelityfx_upscaler_dx12.dll` (FidelityFX SDK, not included), in
`target/release/fidelityfx` or in the folder `VICTORY_FIDELITYFX_DIR` names. Without it the
game runs as by default.

Do not move `victory.exe` after preparing: according to the base, the driver keeps its
pipelines by the program's path.

### Controls

| Key | Button | | Key | Button |
|---|---|---|---|---|
| W A S D | move | | Mouse | camera |
| Shift, Enter | A | | Right / left button | LT (aim) / RT (fire) |
| R, Backspace | B (prompts show R) | | Middle button, H | right stick click |
| Space, X | X | | Ctrl, G | left stick click |
| F, Y | Y | | Q / E | LB / RB |
| Esc | Menu | | Tab, V | View |
| Arrow keys | D-pad | | F9 | release or capture the mouse |
| F1 | settings | | `[` and `]` | mouse speed |
| F6 | start or end a video | | | |

Prompts name the mouse buttons: `LMB` for RT, `RMB` for LT. On foot, not aiming, the left
button pressed again within 450 ms also presses B: the quick events that ask for a button to be
pressed again and again take the left button, as on PC.

Flying (as pilot of a plane or helicopter):

| Key | Does |
|---|---|
| W / S | throttle up / down (RT / LT) |
| A / D | rudder (LB / RB) |
| Arrow keys, or numpad 8, 2 (or 5), 4, 6 | left stick: pitch and roll, coming in over a third of a second |
| I J K L | camera (right stick) |
| Left button | A (fire) |

### On-screen usage

In the upper left corner: `FPS 14.2  CPU 80%  GPU 85%  VRAM 6.9/6.6  RAM 14.0/16`.
VRAM is what the game uses and what Windows grants it; going past the limit lowers the frame
rate. Turn it off in F1.

### Frame generation

Off unless asked for. It needs two more of AMD's files, which a script gets from AMD's
GitHub and checks (about 28 MB; AMD's license is saved beside them). Put them with the
upscaler's, in the folder `VICTORY_FIDELITYFX_DIR` names or `target\release\fidelityfx`:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\get-amd-fsr.ps1 -To 'target\release\fidelityfx'
```

In the cell the game ran at 16.1 fps with it and 16.7 without (one run each), and about twice
as many were shown (the on-screen usage says `FPS 16.0 FG 32`; videos held 25 to 29 different
ones a second). The controls answer later, as each frame waits for the next. With the camera or
a person moving fast, edges of arms and hair break up, the more the lower the frame rate (bad
at 8 fps, in the opening), and the black bars of cutscenes get faint smears. 7 runs, no hang.

Until 2026-12-02 trees came and went, and the picture changed brightness, in every other
frame (43 to 47 % of the frames of a boat ride flashed): the game's scene was given to AMD's
generator as the picture without the interface, and generated frames came out of it as another
picture. It is no longer given (`VICTORY_FRAMEGEN_HUDLESS=1` gives it again): 0.2 to 0.8 %, as
without frame generation, and the map and texts stay still.

### Recording videos

**F6** starts a video and F6 again ends it; closing the game ends it too. The files are in
`Videos\VIx-dev`: MP4 (H.264 and AAC), at most about 70 pictures a second, 35 MB a minute in the
cell (twice that with frame generation). While it records, Windows draws a yellow border around the window, which is not in
the video.

`vix-record.exe` makes them, a process of its own that uses the card's video encoder, so a
video survives a crash of the game. It records the game's window and the game's sound only:
no other program, microphone or mouse pointer. In the cell the frame rate was the same with
and without it (13.3 to 14.4 and 13.3 to 14.8 fps); it took 0.1 of a CPU core and 90 MB.
Videos show the game: keep them out of this repository.

## Tests

Automated tests (`cargo test`), 2026-12-02:

| Module | Result |
|---|---|
| `victory-gpu` (on one thread) | 924 pass, 1 fails (`every_switch_of_the_translator_is_in_the_key`, which already fails in the base); `places_written_after_sending_are_learned` fails in some runs of all and passes in others or alone: it finds an address another test marked |
| `victory-hle`, `victory-core`, `victory-game` | no failures; `xmem::a_read_by_range_waits_only_for_a_remapping_that_meets_it` (it times threads) failed once of two |
| `cargo xtask policy` | reports 1 file, `heap_sites/frame_users.rs`, which comes from the base and was not changed |

Automated runs: the game starts, skips the cutscenes with Enter and closes by itself, almost
always after 2 min 15 s.

| Configuration | Runs | Hung |
|---|---|---|
| Default: upload buffers in blocks (`VICTORY_BUFFER_POOL=upload`), texture eviction on | 18 | **0** |
| The same with `VICTORY_CARD_CPU_HEAP=1`: `-Fast` 16 times, default once | 17 | 1 |
| The same, and the constants of lists on the card from a pool, all `-Fast` | 12 | **0** |
| The same with the settings of the night of 2026-11-30 (the default now), all `-Fast` | 18 (10 of them with one more setting changed) | **0** |
| Texture blocks of 16 MiB (64 before), `-Fast`: rides of about 5 minutes from a save, through the cutscenes and onto the boat (2 with frame generation, 4 with one setting changed) | 9 | **0** |
| `-Fast` short of memory on purpose (`VICTORY_SHARED_FLOOR_MB=2800`), recording a video: over 65,000 windows refused, no error, the picture as usual | 1 | **0** |
| All CPU buffers in blocks (`VICTORY_BUFFER_POOL=1`), with and without eviction | 18 | **0** |
| Former stable mode (`VICTORY_SPARE_OPEN=1` and its earlier version), about 20% slower | 17 | **0** |
| None of these, in several configurations | 31 | 13 |
| Texture eviction alone (`VICTORY_SAMPLED_EVICT=1`) | 7 | 4, and 1 ran out of memory |

Half of the 18 runs of the default used `-Fast`; one more, of 10 minutes in the cell with
`-Fast`, held 16 fps with its memory use flat. Four or five clean runs prove nothing here:
at the measured rate several fixes looked good by luck. Use at least 8. The runs reach the
prologue's cell and no further.

## Known issues

1. **The card reads freed memory** (`0x887A0006`): in the opening and, in play, right before
   the bank robbery. It hung the card in about 4 of 10 starts, nearly always on the command
   lists' scratch memory. It happened only on PCs with less than 24 GB of RAM, where the base
   gives every buffer an allocation of its own and unmaps it as soon as it is freed. With
   upload buffers cut from blocks, as on bigger PCs, the memory stays mapped and the card no
   longer hangs. On 2026-11-30 it happened once more in 17 runs, in the copies of lists'
   constants on the card, which were freed the same way; they now come from a pool, and 12
   runs were clean, too few to call it fixed. **What reads it is still not known**, so a wrong
   read may still show as a
   flicker. Ruled out, each with the hang reproduced: 4 KiB textures, freeing memory later,
   slack at the end of blocks, indirect draws without batching, allocators that are not
   shared, and turning off `JOIN_PARTS`, `RELAY_COPY`, `PRELUDE_UPLOADS`, `UPLOAD_AHEAD`,
   `WIDE_BACK` and `JOIN_COPIES`.
2. **Low detail right after cuts**: for a few seconds after a cut models and textures are
   simple, and in the opening's first seconds people have no faces yet. Grey faces, white
   eyes, wrong patterns on clothes, black walls and buildings without textures were one
   fault: with `LEVELS_ON_DEMAND=auto` whole textures filled the card while 21,000 waited.
   With `0` only the levels a view shows are kept: about 4,000 wait, 4.5 GB go up in three
   minutes instead of 17, and in the opening they were right in most shots; now and then one
   still arrives late.
3. **Memory spikes at scene cuts**: in the bank the shared memory went from 6.4 to 7.7 GB in
   two seconds and the game closed (`0x8007000E`). It now has over 1 GB more to spare, and
   refuses new copies of game memory before the limit instead of closing: something may be
   missing from the picture for a moment. Before that, the card's own memory went past its
   limit and Windows reset the card (`0x887A0007`), twice. None of these places has been
   played again since.
4. **Lighting differs from the console**: ray tracing is off and a simple stand-in is used.
5. **The CPU is at its limit**: the card waits about 25% of the time. In the opening the CPU
   is what limits the frame rate.
6. **540p with FSR** gains only 1 to 2 fps in the cell, as the CPU limits the rest, and some
   distant textures arrive later.
7. **The card's memory grows in long sessions**: in a session of 35 minutes it went from 5.9 to
   6.8 GB and passed Windows' limit (6.6) after about 25: the card then took 130 to 560 ms a
   frame instead of 45 (2 to 7 fps in the camp). Textures were only 1.1 to 1.5 GB of it; what
   grew is outside them (probably the driver's pipelines and render targets). Texture blocks of 16 MiB
   give back about 200 MB; the rest is not found yet. Restarting the game starts it low again.
8. **Textures are let go and made again all the time**: the card is always over the line
   textures are kept under, so whatever was not drawn for 1.5 to 15 s goes (289,000 in the
   35 minutes, of which 191,000 came back). Some of the flicker on foliage may come from it.

## On other machines

None of this was tested outside the [test machine](#test-machine): these are the things to
try first. The switches are environment variables; the values used here are in
[scripts/vix-env.ps1](scripts/vix-env.ps1), with the reason for each.

| Your machine | What to change in `vix-env.ps1` |
|---|---|
| AMD with 12 GB of VRAM or more | `TEXTURE_ROOM_PERCENT` at 80 to 90; `POOL_SMALL` at `0` |
| NVIDIA | without `CARD_AWAKE`: the base measured it slower there |
| 24 GB of RAM or more | remove `BUFFER_POOL`, `WINDOW_KB`, `WINDOW_TAILS`, `SUBMIT_DEPTH` and `STAGING_MB` |
| NVIDIA RTX | start from the [base's README](docs/README-victory-nvidia.md): it was made for these cards and has DLSS |
| More than one card | `$env:VICTORY_ADAPTER = 'RX 7600'` (part of the name) before starting |
| Less than 8 GB of VRAM | `TEXTURE_ROOM_PERCENT` at 50, and expect missing textures |

| Symptom | Likely cause | Try |
|---|---|---|
| Closes with `0x8007000E` | shared memory exhausted (half of the RAM) | a 32 GB page file; close the browser and other recorders; a higher `VICTORY_SHARED_FLOOR_MB` (`1024`; 384 by default) |
| F6 records nothing | `vix-record.exe` is not beside `victory.exe` | build with `-p vix-record`; the log says `no video recorded` and why |
| `0x887A0006` | issue 1 | check that `BUFFER_POOL` is set; else `VICTORY_SPARE_OPEN=1` (slower), and please report it with the log |
| `0x887A0007`, or the frame rate suddenly falling to 3 or 4 | VRAM past its limit (see the on-screen usage) | a lower `TEXTURE_ROOM_PERCENT` (`58`); close programs that use the card |
| Grey skin, black walls | no room for textures, or `LEVELS_ON_DEMAND` not at `0` | close programs that use VRAM; if the on-screen usage shows VRAM to spare, a higher `TEXTURE_ROOM_PERCENT` |
| Heavy stutter in every new place | pipelines not made yet | `-Prepare` again, with the game closed |
| `-Prepare` shows `0xc0000005` | AMD's compiler crashes with more than one process | keep `--jobs 1`, as in the script; repeat with `VICTORY_WARM_BAD=0` |
| The mouse does not move the camera | started with `-Controller`, or the cursor is released | start without `-Controller`; click the window; F9 |
| Drive C filling up | the driver's cache | free some space; it grows past 7 GB |
| Black screen on Windows 10 | DirectX without shader model 6.6 | `victory.exe get-d3d12` ([base's README](docs/README-victory-nvidia.md)) |

More answers: [docs/troubleshooting.md](docs/troubleshooting.md) and
[docs/windows-memory.md](docs/windows-memory.md).

**To report a problem**, send the `play.log` from the `-Data` folder, your hardware, the
Windows and driver versions, and the scene where it happened. The log may contain paths of
your PC: check it first. Do not send game files.

## What this port changes

On top of VIctory-NVIDIA:

- **Shared memory**: command allocators are held only while a list uses them, and shared on
  PCs with less than 24 GB of RAM. Before, they took 1.1 to 1.6 GB and the game closed when
  entering the world.
- **Texture upload memory** is limited on PCs with little RAM.
- **Detection of textures in use** fixed: at low frame rates it took every one for unused.
- **The title's waiting lists** stay closed: 22 ms a frame less on the submitting thread.
- **Upload buffers in blocks** on PCs with little RAM (`VICTORY_BUFFER_POOL=upload`), without
  the 1.6 GB more that doing it for every buffer takes: no more hangs in the tests.
- **Shared memory is never used up**: below `VICTORY_SHARED_FLOOR_MB` no new window of game
  memory is made, and below twice that unused ones are freed early, so that a scene cut does
  not end the game. With the base's `VICTORY_CARD_CPU_HEAP=1` the peak is over 1 GB lower.
- **Constants of lists on the card** come from the pool of scratch buffers, so that their
  memory stays mapped.
- **Frame generation with AMD's own upscaling** on RX 7000 cards (`VICTORY_FSR_FRAMEGEN=1` with
  `VICTORY_PC_FSR=1`); the base allowed it with DLSS or an RX 9000 only.
- **Videos** with F6 (`apps/vix-record`).
- **No motion blur** with `-Fast` (`VICTORY_MOTION_BLUR=0`, after VIctory-NVIDIA-Hybrid).
- **On-screen usage** of FPS, CPU, GPU, VRAM and RAM.
- **Keys** laid out as on PC, and quick taps that are not lost at low frame rates; quick
  events on the left button; keys of their own for flying.
- **Texture blocks of 16 MiB** instead of 64: an empty block goes back sooner, about 200 MB
  less on the card.
- **AMD's FSR** at any scale on the Series S profile as well.
- **Diagnostics**: the address read and the stopped lists when the card hangs, in every
  build, and a census of the card's memory (`VICTORY_ALLOC_CENSUS=1`).

## Contributing

| Branch | What it holds |
|---|---|
| **`shared-memory-16gb`** | VIx-dev's code (the default): start here |
| `windows10-agility-sdk` | this port's earlier code, on the original VIctory; inactive |
| `main` | the original VIctory, without our changes; for reference only |

1. Build and prepare as in [How to run](#how-to-run), and read [AGENTS.md](AGENTS.md), which
   explains how the code is organised.
2. Work on a branch of your own and open a pull request to `shared-memory-16gb`.
3. Before submitting:

   ```powershell
   cargo test -p victory-gpu --lib --locked -- --test-threads=1
   ```

   One failure is expected, the one under [Tests](#tests). For the other modules:
   `cargo test --locked -p victory-hle` (and `victory-core`, `victory-game`, `victory`).
4. Changed performance or stability? State the machine, the scene, how many runs, and the
   before and after, and update this README (its sections and the progress log).
5. Never submit anything from the game, not even screenshots: that is
   [rule number one](docs/asset-policy.md).

**Where help is needed most:** what reads freed memory ([issue 1](#known-issues)), low
detail after cuts (issue 2), CPU time (issue 5), and testing past the prologue, in the open
world and on other AMD cards.

### Measured and left out

Each with the same settings otherwise, one run of three and a half minutes, in the cell:

| Setting | Result |
|---|---|
| `WINDOWS_BAR_PERCENT=97` (from victory-amd: more game memory on the card) | 7 fps: what is drawn into left the card, 125 ms a frame; with `RESIDENCY_HIGH=1` as without it |
| `TEXTURE_MAX=1024` (from victory-amd) | no faster, and textures missing for longer |
| `HEAP_RECHECK=0`, `HELPER_PRIORITY=0`, `JOIN_PARTS=16` with `LAND_SKIP=1`, `INDIRECT_BATCH=1`, `SUBMIT_DEPTH` at 24 or 64, `THIN_THREADS=6`, `WINDOW_KB=128` | no difference beyond the noise (about 1 fps) |

## Progress log

Every step forward is added here and updates the sections above.

| Date | Progress | Cell |
|---|---|---|
| 2026-12-02 | Frame generation no longer makes trees flash; quick events on the left button, keys for flying; texture blocks of 16 MiB | unchanged |
| 2026-11-30 | Played from the cell through the bank and the boat to the plane, 35 minutes without a crash | 15–16.5 fps |
| 2026-11-30 | AMD's frame generation (`-FrameGen`, off by default): about 30 fps shown in the cell | 16 fps, 32 shown |
| 2026-11-30 | Faces, clothes and walls with their textures (only the levels shown are kept); the card kept awake, what is drawn into kept on it, submissions prepared while one is sent | 15–16.5 fps with `-Fast` (14–15 before, the same evening) |
| 2026-11-30 | Videos with F6; 1.2 GB less shared memory and a floor under it, for scene cuts; no motion blur with `-Fast` | unchanged |
| 2026-11-30 | Upload buffers in blocks and texture eviction: 0 hangs in 18 runs at full speed, VRAM within its limit; 540p + FSR measured | 14–16 / 15–17 fps |
| 2026-11-30 | VIx-dev's code becomes the repository's default; credits and contribution guide; README in English | unchanged |
| 2026-11-30 | The project is renamed VIx-dev; its own README; `scripts/play-vix.ps1` | unchanged |
| 2026-11-30 | Stable mode (0 hangs in 17 runs) and fast mode with 22 ms less per frame | 11–12 / 14–15 fps |
| 2026-11-29 | On-screen usage, mouse and keys, 88,560 of 88,561 pipelines prepared | 14–17 fps |
| 2026-11-29 | New base (VIctory-NVIDIA) with memory use fixed for 16 GB of RAM | 15–17 fps |
| 2026-11-29 | Earlier code (branch `windows10-agility-sdk`) | 4.3 fps |
