# VIctory Launcher

An unofficial Windows launcher that sets up and runs [Marvisak/VIctory](https://github.com/Marvisak/VIctory) for you: it installs what's missing, builds VIctory, points it at your game folder and launches it, all from one small window.

> **Not affiliated.** This is a fan-made tool. It is **not affiliated with, endorsed by, or connected to Rockstar Games, Take-Two Interactive, the VIctory project or its author, Microsoft/Xbox, or AMD.** Grand Theft Auto, GTA, Xbox and FidelityFX are trademarks of their respective owners.

> **Made with AI.** This project was written with the help of Claude, an AI assistant made by Anthropic. The author directed the design and tested it on their own PC, but the code has not had an independent security review. Read it before you run it, like any other hobby project.

> **No game files.** This tool does not contain or download any game files. You need to supply your own. The first-launch finder only looks for a folder that's already on your PC.

## What it does

- **Installs what's missing.** On startup it checks for Git, Rust and the Visual Studio C++ Build Tools and installs anything missing through `winget`. While it does, you see a simple "Installing required tools" screen.
- **Builds VIctory.** Clones (or updates) the VIctory source and builds it with Cargo.
- **Sets your game folder.** Writes `game_dir` into VIctory's `victory.toml` for you.
- **Finds your game on first launch.** If there's no settings file next to the exe, it searches your drives for a folder named like "GTA 6" and the `Game.Scarlet.Master.exe` inside it, then asks you to confirm. Or you can enter it manually.
- **Launches it.** Runs `victory run <exe> --execute` with your chosen options.
- **Xbox Series X / Series S mode.** Two icons pick the `--console` mode. In Series S mode it can fetch AMD's FidelityFX upscaler DLL (from AMD's public GPUOpen repo) automatically.
- **CPU rendering option.** A checkbox sets `VICTORY_D3D12_WARP=1` (uses VIctory's diagnostics build). It's slow, but it can't crash your GPU driver. On by default.
- **Recompile shaders.** Runs VIctory's `translate --cache --pipelines` on the shader pack, the game exe and the two helper DLLs, the way VIctory's README does it. The pipeline step can take a long time.
- **Debug menu (1.1).** A collapsible section under the buttons with VIctory's own debug switches: every variable from the "Debugging" table of its README (logging, frame capture and dumps, D3D12 debug layer, DRED, shader tracing and more), the `run` flags (`--unimplemented`, `--strict`, title arguments), and buttons for its other commands (`config`, `census`, `shader-info`, `inspect`, `translate`, `lib-exports`). Anything set there uses VIctory's diagnostics build, which the launcher builds for you.
- **Forks.** A **Settings** screen lists forks of VIctory, most stars first. Pick one with **Use**, then press Install / Update to build it. Forks are other people's code and run on your PC when built, so only pick ones you trust.
- **Resizable window.** Drag the edges to resize. The layout adapts, and a **UI size** slider in Settings scales everything (useful on mixed-scaling multi-monitor setups).
- **Update checks.** Tells you when VIctory has new commits. On startup it checks this repo's Releases and asks before updating the launcher itself: **Update now** or **Not now**. Nothing downloads unless you say so, and you can cancel mid-download.
- **Controller support.** Xbox controller (XInput): D-pad or left stick to move, **A** to press, **B** to deselect.
- **Remembers your settings** in a small text file next to the exe.

## Requirements

- Windows 10 or 11, 64-bit
- A CPU with AVX2 (VIctory needs it)
- `winget` (built into Windows 11 and current Windows 10) and an internet connection
- Several GB of free disk space. The Visual Studio Build Tools are big, and the first VIctory build takes a while
- A D3D12-capable GPU
- Your own game files

## Using it

1. Download `victory-launcher.exe` from the [Releases](../../releases) page and run it.
2. Windows SmartScreen may warn that the app is unrecognized, because it isn't code-signed. Click **More info**, then **Run anyway**, only if you're comfortable with that. If you'd rather not, build it from source (below).
3. If tools are missing, let it install them (Windows may ask for permission). This can take a few minutes.
4. Confirm your game folder on the first-launch screen, or pick it yourself.
5. Press **Install / Update**, then **Launch**.

Want a different build of VIctory? Open **Settings**, pick a fork from the list, and press **Install / Update** again. Only pick forks you trust, since their code is built and run on your PC.

VIctory is an early project. Check [its own README](https://github.com/Marvisak/VIctory) for what currently works. This launcher doesn't change what VIctory can do.

## Building from source

You need Rust and the MSVC build tools.

```
git clone https://github.com/<your-username>/victory-launcher
cd victory-launcher
cargo build --release
```

The exe is at `target\release\victory-launcher.exe`. The build embeds `assets/icon.ico` into the exe through `build.rs`, so keep that file and `build.rs` in place. The background in `assets/bg.jpg` is a generic placeholder. Replace it with your own (1024x1024) if you like.

## Releasing an update (for the maintainer)

The launcher checks the latest GitHub Release on every startup. To publish an update:

1. Raise `version` in `Cargo.toml` (for example `1.3.2`).
2. `cargo build --release`.
3. Create a new Release with a matching tag (`v1.3.2`) and attach the exe, named exactly `victory-launcher.exe`.

The release must be a normal release, not a draft or pre-release, or the launcher won't see it. Launchers older than 1.2 can't update themselves and need the exe downloaded by hand.

The repo is set in the `UPDATE_REPO` constant near the top of `src/main.rs` (`owner/repo` or the full GitHub URL both work). Keep two-factor authentication on for the account that owns this repo, because anyone who controls the releases controls what users' launchers download.

## Antivirus note

The exe is unsigned and it launches `winget`, `git` and `cargo` in the background. Some antivirus programs flag that kind of behavior as suspicious, even though nothing malicious is going on. If you're unsure, read the source or build it yourself.

## License

MIT, see [LICENSE](LICENSE). This applies to the launcher's own code only. VIctory is a separate project with its own license, and the AMD FidelityFX SDK has its own license too. Neither is included in this repo.
