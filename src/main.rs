#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! VIctory Launcher GUI: installs prerequisites, clones + builds Marvisak/VIctory,
//! writes victory.toml with your game dir, and launches with optional CPU (WARP) rendering.

use eframe::egui::{self, Color32, RichText};
use std::env;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const REPO_URL: &str = "https://github.com/Marvisak/VIctory.git";

const UPDATE_REPO: &str = "https://github.com/tkmnzk/VIctory-Launcher";
const EXE_ASSET: &str = "victory-launcher.exe";

// ---------- plumbing ----------

enum Msg {
    Line(String),
    Done(bool),
    Behind(u32),
    FxDir(String),
    Started,
    ToolsDone(bool),
    Detected(Vec<(String, String)>),
    Updating(Option<String>),
    Banner(String),
    Offer(String, String),
    SourceChecked(String, String, Result<bool, String>),
    Forks(Result<Vec<(String, String, u32)>, String>),
}

#[derive(Clone)]
struct Logger {
    tx: Sender<Msg>,
    ctx: egui::Context,
}

impl Logger {
    fn log(&self, s: impl Into<String>) {
        let _ = self.tx.send(Msg::Line(s.into()));
        self.ctx.request_repaint();
    }
    fn fx_dir(&self, p: String) {
        let _ = self.tx.send(Msg::FxDir(p));
        self.ctx.request_repaint();
    }
    fn source_checked(&self, url: String, name: String, r: Result<bool, String>) {
        let _ = self.tx.send(Msg::SourceChecked(url, name, r));
        self.ctx.request_repaint();
    }
    fn offer(&self, tag: String, url: String) {
        let _ = self.tx.send(Msg::Offer(tag, url));
        self.ctx.request_repaint();
    }
    fn forks(&self, r: Result<Vec<(String, String, u32)>, String>) {
        let _ = self.tx.send(Msg::Forks(r));
        self.ctx.request_repaint();
    }
    fn banner(&self, s: String) {
        let _ = self.tx.send(Msg::Banner(s));
        self.ctx.request_repaint();
    }
    fn detected(&self, v: Vec<(String, String)>) {
        let _ = self.tx.send(Msg::Detected(v));
        self.ctx.request_repaint();
    }
    fn updating(&self, t: Option<String>) {
        let _ = self.tx.send(Msg::Updating(t));
        self.ctx.request_repaint();
    }
    fn tools_done(&self, ok: bool) {
        let _ = self.tx.send(Msg::ToolsDone(ok));
        self.ctx.request_repaint();
    }
    fn started(&self) {
        let _ = self.tx.send(Msg::Started);
        self.ctx.request_repaint();
    }
    fn behind(&self, n: u32) {
        let _ = self.tx.send(Msg::Behind(n));
        self.ctx.request_repaint();
    }
    fn done(&self, ok: bool) {
        let _ = self.tx.send(Msg::Done(ok));
        self.ctx.request_repaint();
    }
}

fn hide_window(c: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let _ = c;
}

fn pump<R: std::io::Read + Send + 'static>(l: Logger, r: R) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut rd = BufReader::new(r);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match rd.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let s = String::from_utf8_lossy(&buf);
                    // cargo/winget use \r for progress bars; keep the last segment
                    let line = s.trim_end().rsplit('\r').next().unwrap_or("").to_string();
                    if !line.trim().is_empty() {
                        l.log(line);
                    }
                }
            }
        }
    })
}

/// Run a command, streaming output into the log. True on exit code 0.
fn run(l: &Logger, prog: &str, args: &[&str], cwd: Option<&Path>, envs: &[(&str, &str)]) -> bool {
    l.log(format!("> {prog} {}", args.join(" ")));
    let mut c = Command::new(prog);
    c.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    for (k, v) in envs {
        c.env(k, v);
    }
    hide_window(&mut c);
    let mut child = match c.spawn() {
        Ok(c) => c,
        Err(e) => {
            l.log(format!("[error] couldn't start {prog}: {e}"));
            return false;
        }
    };
    let t1 = pump(l.clone(), child.stdout.take().unwrap());
    let t2 = pump(l.clone(), child.stderr.take().unwrap());
    let ok = child.wait().map(|s| s.success()).unwrap_or(false);
    let _ = t1.join();
    let _ = t2.join();
    ok
}

fn works(prog: &str, args: &[&str]) -> bool {
    let mut c = Command::new(prog);
    c.args(args).stdout(Stdio::null()).stderr(Stdio::null()).stdin(Stdio::null());
    hide_window(&mut c);
    c.status().map(|s| s.success()).unwrap_or(false)
}

fn add_to_path(p: &str) {
    if !Path::new(p).exists() {
        return;
    }
    let cur = env::var("PATH").unwrap_or_default();
    if !cur.to_lowercase().contains(&p.to_lowercase()) {
        env::set_var("PATH", format!("{p};{cur}"));
    }
}

fn refresh_paths() {
    if let Ok(home) = env::var("USERPROFILE") {
        add_to_path(&format!("{home}\\.cargo\\bin"));
    }
    add_to_path("C:\\Program Files\\Git\\cmd");
}

fn have_msvc() -> bool {
    let vswhere = "C:\\Program Files (x86)\\Microsoft Visual Studio\\Installer\\vswhere.exe";
    if !Path::new(vswhere).exists() {
        return false;
    }
    let mut c = Command::new(vswhere);
    c.args([
        "-latest", "-products", "*",
        "-requires", "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
        "-property", "installationPath",
    ]);
    hide_window(&mut c);
    matches!(c.output(), Ok(o) if o.status.success() && !o.stdout.is_empty())
}

// ---------- steps ----------

/// Quick, silent check used at startup.
fn prereqs_missing() -> bool {
    refresh_paths();
    !(works("git", &["--version"])
        && works("rustup", &["--version"])
        && works("cargo", &["--version"])
        && have_msvc())
}

fn ensure_prereqs(l: &Logger) -> Result<(), String> {
    l.log("== Checking system ==");
    if !cfg!(windows) {
        return Err("VIctory is Windows 10/11 x64 only.".into());
    }
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        if !is_x86_feature_detected!("avx2") {
            return Err("Your CPU has no AVX2. VIctory needs it.".into());
        }
        l.log("[ok] CPU has AVX2");
    }
    refresh_paths();

    let mut missing: Vec<(&str, &str, Option<&str>)> = Vec::new();
    if works("git", &["--version"]) {
        l.log("[ok] git");
    } else {
        l.log("[missing] git");
        missing.push(("git", "Git.Git", None));
    }
    if works("rustup", &["--version"]) && works("cargo", &["--version"]) {
        l.log("[ok] rustup/cargo");
    } else {
        l.log("[missing] rustup/cargo");
        missing.push(("rustup", "Rustlang.Rustup", None));
    }
    if have_msvc() {
        l.log("[ok] MSVC build tools");
    } else {
        l.log("[missing] MSVC build tools");
        missing.push((
            "MSVC build tools",
            "Microsoft.VisualStudio.2022.BuildTools",
            Some("--passive --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"),
        ));
    }
    if missing.is_empty() {
        return Ok(());
    }
    if !works("winget", &["--version"]) {
        l.banner("Windows Package Manager (winget) is missing, so the launcher can't install git, Rust or the build tools. Install \"App Installer\" from the Microsoft Store and restart the launcher, or install those three by hand.".into());
        return Err("winget isn't available.".into());
    }
    l.log("== Installing missing stuff via winget (a UAC prompt may appear) ==");
    for (name, id, ov) in &missing {
        l.log(format!("Installing {name}..."));
        let mut args = vec![
            "install", "-e", "--id", id,
            "--accept-package-agreements", "--accept-source-agreements",
        ];
        if let Some(o) = ov {
            args.push("--override");
            args.push(o);
        }
        if !run(l, "winget", &args, None, &[]) {
            return Err(format!("winget failed installing {name}."));
        }
    }
    refresh_paths();
    if !works("git", &["--version"]) || !works("cargo", &["--version"]) || !have_msvc() {
        return Err("Installed, but not detected yet. Restart this app (or log out/in) and run Install again.".into());
    }
    Ok(())
}

/// VIctory's BCPack constant tables. The official repo tracks them; some forks don't, and the
/// build can't compile without them. Pinned to one commit and checked by SHA-256 (same values
/// as the DexNom setup script), so a moving branch can't change what gets built.
const BCPACK_REL: [&str; 4] = ["crates", "victory-formats", "src", "bcpack-tables.bin"];
const BCPACK_URL: &str = "https://raw.githubusercontent.com/Marvisak/VIctory/2849477415a46f5a079c85cf3e64a3dff32f713c/crates/victory-formats/src/bcpack-tables.bin";
const BCPACK_SHA256: &str = "1F1D4760419202BB5672F0C428CE51E456B5D08FBAEC8F371D043FD94E01C36B";

/// SHA-256 of a file via Windows' certutil, uppercase hex with no spaces.
fn sha256_of(path: &Path) -> Option<String> {
    let mut c = Command::new("certutil.exe");
    c.args(["-hashfile", &path.to_string_lossy(), "SHA256"]).stdin(Stdio::null());
    hide_window(&mut c);
    let out = c.output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .nth(1)
        .map(|h| h.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_uppercase())
}

/// Makes sure bcpack-tables.bin is present and correct, downloading it from the official repo
/// if the chosen source doesn't include it. Runs after every checkout, since switching sources
/// removes it.
fn ensure_bcpack(l: &Logger, dir: &Path) -> Result<(), String> {
    let mut dest = dir.to_path_buf();
    for part in BCPACK_REL {
        dest.push(part);
    }
    if dest.is_file() && sha256_of(&dest).as_deref() == Some(BCPACK_SHA256) {
        return Ok(());
    }
    l.log("This source doesn't include a verified bcpack-tables.bin. Downloading it from the official VIctory repo...");
    if let Some(parent) = dest.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let d = dest.to_string_lossy().to_string();
    let mut c = Command::new("curl.exe");
    c.args(["-sL", "-f", "--max-time", "120", "-o", &d, BCPACK_URL])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    hide_window(&mut c);
    let downloaded = c.status().map(|st| st.success()).unwrap_or(false);
    if !downloaded || sha256_of(&dest).as_deref() != Some(BCPACK_SHA256) {
        let _ = std::fs::remove_file(&dest);
        return Err("Couldn't get a verified bcpack-tables.bin from the official repo. Check your internet connection and try again.".into());
    }
    l.log("bcpack-tables.bin downloaded and verified.");
    Ok(())
}

/// The source's default branch (e.g. "main" or "master"), from the remote's HEAD.
fn default_branch(dir: &Path) -> Option<String> {
    let out = git_out(&["ls-remote", "--symref", "origin", "HEAD"], dir)?;
    out.lines().find_map(|ln| {
        ln.strip_prefix("ref: refs/heads/")
            .and_then(|r| r.split_whitespace().next())
            .map(String::from)
    })
}

fn fetch_repo(l: &Logger, dir: &Path, repo: &str) -> Result<(), String> {
    l.log(format!("== Getting VIctory source from {repo} =="));
    if dir.join(".git").exists() {
        // Point at the chosen source, fetch it, then check out its default branch. A fork's
        // history can diverge from the official repo, so a plain fast-forward pull can't work
        // for every source. This folder is build output the launcher owns, so local edits here
        // are replaced.
        run(l, "git", &["remote", "set-url", "origin", repo], Some(dir), &[]);
        if !run(l, "git", &["fetch", "origin"], Some(dir), &[]) {
            return Err("Couldn't reach that source. Check the link and your internet connection.".into());
        }
        let branch = default_branch(dir).unwrap_or_else(|| "main".to_string());
        l.log(format!("Checking out {branch} from the source (local edits in this folder are replaced)."));
        let start = format!("origin/{branch}");
        if !run(l, "git", &["checkout", "-f", "-B", &branch, &start], Some(dir), &[]) {
            return Err("git couldn't check out the source's branch.".into());
        }
    } else {
        let d = dir.to_string_lossy().to_string();
        if !run(l, "git", &["clone", repo, &d], None, &[]) {
            return Err("git clone failed.".into());
        }
    }
    if !dir.join("Cargo.toml").is_file() || !dir.join("crates").is_dir() {
        return Err("This repo doesn't look like a VIctory source (no Cargo.toml or crates folder), so it can't be built. Pick a different source in Settings.".into());
    }
    ensure_bcpack(l, dir)?;
    Ok(())
}

fn is_inside(child: &Path, parent: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().to_lowercase().replace('/', "\\").trim_end_matches('\\').to_string();
    let (c, p) = (norm(child), norm(parent));
    c == p || c.starts_with(&format!("{p}\\"))
}

/// Writes game_dir into victory.toml (creating it from the example if needed).
fn write_config(l: &Logger, install: &Path, game: &Path) -> Result<(), String> {
    l.log("== Writing victory.toml ==");
    if is_inside(game, install) {
        return Err("Game dir can't be inside the VIctory repo folder (the tools refuse that). Pick another spot or another install dir.".into());
    }
    let g = game.to_string_lossy().to_string();
    if g.contains('\'') {
        return Err("Game path contains a ' character, which breaks the TOML. Rename the folder.".into());
    }
    let cfg = install.join("victory.toml");
    let src = if cfg.exists() { cfg.clone() } else { install.join("victory.example.toml") };
    let text = std::fs::read_to_string(&src).map_err(|e| format!("can't read {}: {e}", src.display()))?;
    let new_line = format!("game_dir = '{g}'");
    let mut replaced = false;
    let mut lines: Vec<String> = text
        .lines()
        .map(|ln| {
            if !replaced && ln.trim_start().starts_with("game_dir") {
                replaced = true;
                new_line.clone()
            } else {
                ln.to_string()
            }
        })
        .collect();
    if !replaced {
        let pos = lines.iter().position(|x| x.trim() == "[paths]").map(|i| i + 1);
        match pos {
            Some(i) => lines.insert(i, new_line),
            None => {
                lines.push("[paths]".into());
                lines.push(new_line);
            }
        }
    }
    std::fs::write(&cfg, lines.join("\n") + "\n").map_err(|e| format!("can't write victory.toml: {e}"))?;
    l.log(format!("game_dir = {g}"));
    Ok(())
}

fn exe_for(install: &Path, diag: bool) -> PathBuf {
    install
        .join("target")
        .join(if diag { "diag" } else { "release" })
        .join("victory.exe")
}

/// CPU rendering and the debug options live in the diagnostics build, so that's what gets
/// built when any of them is on.
fn build(l: &Logger, install: &Path, diag: bool) -> Result<PathBuf, String> {
    let exe = exe_for(install, diag);
    if diag {
        l.log("== Building DIAGNOSTICS profile (needed for CPU rendering / debug options). First build is slow ==");
        if !run(l, "cargo", &["build", "--profile", "diag", "-p", "victory", "--features", "diagnostics"], Some(install), &[]) {
            return Err("cargo build (diag) failed. Read the log.".into());
        }
    } else {
        l.log("== Building release. First build is slow ==");
        if !run(l, "cargo", &["build", "--release", "-p", "victory"], Some(install), &[]) {
            return Err("cargo build (release) failed. Read the log.".into());
        }
    }
    if !exe.exists() {
        return Err(format!("Build OK but {} is missing.", exe.display()));
    }
    Ok(exe)
}

fn git_out(args: &[&str], cwd: &Path) -> Option<String> {
    let mut c = Command::new("git");
    c.args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    hide_window(&mut c);
    let o = c.output().ok()?;
    if o.status.success() {
        Some(String::from_utf8_lossy(&o.stdout).trim().to_string())
    } else {
        None
    }
}

/// How many commits the local VIctory checkout is behind its upstream.
fn fetch_and_count(install: &Path) -> Result<u32, String> {
    if !install.join(".git").exists() {
        return Err("not installed yet".into());
    }
    git_out(&["fetch", "--quiet"], install).ok_or("git fetch failed (offline?)")?;
    let n = git_out(&["rev-list", "--count", "HEAD..@{u}"], install)
        .or_else(|| git_out(&["rev-list", "--count", "HEAD..origin/main"], install))
        .ok_or("couldn't compare with upstream")?;
    n.trim().parse::<u32>().map_err(|e| e.to_string())
}

fn check_updates(l: &Logger, install: &Path) -> Result<(), String> {
    refresh_paths();
    if !install.join(".git").exists() {
        return Err("VIctory isn't installed in that folder yet. Hit Install / Update.".into());
    }
    l.log("== Checking VIctory for updates ==");
    let n = fetch_and_count(install)?;
    l.behind(n);
    if n == 0 {
        l.log("Up to date.");
    } else {
        l.log(format!("{n} new commit(s) available:"));
        if let Some(out) = git_out(&["log", "HEAD..@{u}", "--oneline", "-n", "8"], install) {
            for line in out.lines() {
                l.log(format!("  {line}"));
            }
        }
        l.log("Hit Install / Update to pull and rebuild.");
    }
    Ok(())
}

const FFX_REPO: &str = "https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK.git";
const FFX_FILES: [&str; 2] = [
    "/Kits/FidelityFX/signedbin/amd_fidelityfx_upscaler_dx12.dll",
    "/Kits/FidelityFX/signedbin/amd_fidelityfx_loader_dx12.dll",
];

fn fx_clone_dir() -> PathBuf {
    let base = env::var("LOCALAPPDATA")
        .or_else(|_| env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("victory-launcher").join("fidelityfx-sdk")
}

fn fx_signedbin() -> PathBuf {
    fx_clone_dir().join("Kits").join("FidelityFX").join("signedbin")
}

/// True when `fx` is empty or points into the folder this launcher manages itself.
fn fx_is_managed(fx: &str) -> bool {
    fx.trim().is_empty() || is_inside(Path::new(fx.trim()), &fx_clone_dir())
}

/// Sparse-clones just the upscaler + loader DLLs from AMD's SDK repo (about 35 MB once).
/// Returns the signedbin folder to hand to VIctory.
fn ensure_fidelityfx(l: &Logger, refresh: bool) -> Result<String, String> {
    refresh_paths();
    if !works("git", &["--version"]) {
        return Err("git isn't installed yet. Run Install / Update first.".into());
    }
    let dir = fx_clone_dir();
    let bin = fx_signedbin();
    let dll = bin.join("amd_fidelityfx_upscaler_dx12.dll");
    l.log("== FidelityFX: getting AMD's upscaler DLL (about 35 MB, one time) ==");

    let mut sparse: Vec<&str> = vec!["sparse-checkout", "set", "--no-cone"];
    sparse.extend(FFX_FILES);

    if dir.join(".git").exists() {
        if refresh || !dll.exists() {
            run(l, "git", &sparse, Some(&dir), &[]); // also restores a deleted DLL
            if !run(l, "git", &["pull", "--ff-only"], Some(&dir), &[]) {
                if !dll.exists() {
                    return Err("couldn't download FidelityFX (offline?).".into());
                }
                l.log("[warn] couldn't update FidelityFX, using the copy you already have.");
            }
        }
    } else {
        if let Some(parent) = dir.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let d = dir.to_string_lossy().to_string();
        if !run(
            l,
            "git",
            &["clone", "--depth", "1", "--filter=blob:none", "--sparse", FFX_REPO, &d],
            None,
            &[],
        ) {
            return Err("couldn't download FidelityFX (offline?).".into());
        }
        if !run(l, "git", &sparse, Some(&dir), &[]) {
            return Err("FidelityFX checkout failed.".into());
        }
    }
    if !dll.exists() {
        return Err("FidelityFX downloaded but amd_fidelityfx_upscaler_dx12.dll is missing.".into());
    }
    Ok(bin.to_string_lossy().to_string())
}

fn install_all(
    l: &Logger,
    install: &Path,
    game: &Path,
    diag: bool,
    series_s: bool,
    fx: &str,
    repo: &str,
) -> Result<(), String> {
    ensure_prereqs(l)?;
    fetch_repo(l, install, repo)?;
    if install.join("xtask").is_dir() {
        let _ = run(l, "cargo", &["xtask", "install-hooks"], Some(install), &[]); // non-fatal
    }
    write_config(l, install, game)?;
    build(l, install, diag)?;
    if series_s && fx_is_managed(fx) {
        match ensure_fidelityfx(l, true) {
            Ok(p) => l.fx_dir(p),
            Err(e) => l.log(format!("[warn] {e} The title's own upscaler DLLs will run instead.")),
        }
    }
    l.behind(0);
    l.log("== Install finished. Hit Launch. ==");
    Ok(())
}

#[derive(Clone)]
struct RunOpts {
    cpu: bool,
    diag: bool,
    series_s: bool,
    fx: String,
    envs: Vec<(String, String)>,
    unimpl: u8, // 0 = default, 1 = trap, 2 = zero
    strict: bool,
    title_args: String,
    repo: String,
}

/// Splits a command line into arguments (spaces separate, "double quotes" group).
fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut any = false;
    for ch in s.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn launch(l: &Logger, install: &Path, game: &Path, title_exe: &Path, o: &RunOpts) -> Result<(), String> {
    if !game.is_dir() {
        return Err("Your game folder isn't there anymore. Pick it again with Browse.".into());
    }
    if !title_exe.exists() {
        return Err("Pick the game's .exe first (the title exe inside your dump).".into());
    }
    refresh_paths();
    write_config(l, install, game)?; // keep config in sync with the GUI
    let mut exe = exe_for(install, o.diag);
    if !exe.exists() {
        l.log("Needed build doesn't exist yet, building it first...");
        exe = build(l, install, o.diag)?;
    }
    l.log(format!(
        "== Launching as Xbox {} ({}{}) ==",
        if o.series_s { "Series S" } else { "Series X" },
        if o.cpu { "CPU/WARP rendering" } else { "GPU rendering" },
        if o.diag { ", diagnostics build" } else { "" }
    ));
    let mut c = Command::new(&exe);
    c.arg("run")
        .arg(title_exe)
        .arg("--execute")
        .arg("--console")
        .arg(if o.series_s { "series-s" } else { "series-x" })
        .current_dir(install);
    match o.unimpl {
        1 => {
            c.arg("--unimplemented").arg("trap");
        }
        2 => {
            c.arg("--unimplemented").arg("zero");
        }
        _ => {}
    }
    if o.strict {
        c.arg("--strict");
    }
    let extra = split_args(&o.title_args);
    if !extra.is_empty() {
        c.arg("--");
        c.args(&extra);
    }
    if o.cpu {
        c.env("VICTORY_D3D12_WARP", "1");
    }
    for (k, v) in &o.envs {
        c.env(k, v);
        l.log(format!("{k}={v}"));
    }
    // Series S mode: upscale with the PC build of AMD FidelityFX (auto-downloaded if needed).
    if o.series_s {
        let mut fx = o.fx.trim().to_string();
        let have = !fx.is_empty() && Path::new(&fx).join("amd_fidelityfx_upscaler_dx12.dll").exists();
        if !have && fx_is_managed(&fx) {
            match ensure_fidelityfx(l, false) {
                Ok(p) => {
                    l.fx_dir(p.clone());
                    fx = p;
                }
                Err(e) => l.log(format!("[warn] {e} The title's own upscaler DLLs will run instead.")),
            }
        }
        if !fx.is_empty() {
            if Path::new(&fx).join("amd_fidelityfx_upscaler_dx12.dll").exists() {
                c.env("VICTORY_FIDELITYFX_DIR", &fx);
                l.log(format!("FidelityFX dir: {fx}"));
            } else {
                l.log("[warn] amd_fidelityfx_upscaler_dx12.dll isn't in that FidelityFX folder, so the title's own DLLs will run.");
            }
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0000_0010); // CREATE_NEW_CONSOLE so you see its log
    }
    c.spawn().map_err(|e| format!("couldn't start victory.exe: {e}"))?;
    l.log("Started in its own console window.");
    Ok(())
}

/// The files VIctory's README feeds to `translate`: shader pack, the title exe, and two DLLs.
fn translate_paths(game: &Path, exe: &Path) -> Vec<String> {
    let cands = [
        game.join("shaders.rpf"),
        exe.to_path_buf(),
        game.join("XboxBvhBuilder.dll"),
        game.join("amd_fidelityfx_upscaler_xbox.dll"),
    ];
    let v: Vec<String> = cands.iter().filter(|p| p.is_file()).map(|p| p.to_string_lossy().to_string()).collect();
    if v.is_empty() {
        vec![game.to_string_lossy().to_string()]
    } else {
        v
    }
}

/// Runs one `victory <args>` command and streams its output into the log.
fn run_tool(l: &Logger, install: &Path, game: &Path, diag: bool, args: Vec<String>, log_env: &str) -> Result<(), String> {
    refresh_paths();
    let mut exe = exe_for(install, diag);
    if !exe.exists() {
        let alt = exe_for(install, !diag);
        if alt.exists() {
            exe = alt; // any build can run the tools
        } else {
            return Err("Not built yet. Run Install / Update first.".into());
        }
    }
    if !game.as_os_str().is_empty() {
        write_config(l, install, game)?;
    }
    l.log(format!("== victory {} ==", args.join(" ")));
    let e = exe.to_string_lossy().to_string();
    let a: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let envs: Vec<(&str, &str)> = if log_env.trim().is_empty() { vec![] } else { vec![("VICTORY_LOG", log_env.trim())] };
    if run(l, &e, &a, Some(install), &envs) {
        Ok(())
    } else {
        Err("the command reported an error. See the log.".into())
    }
}


// ---------- launcher self-update + forks (GitHub) ----------

fn parse_ver(s: &str) -> Option<(u32, u32, u32)> {
    let s = s.trim().trim_start_matches(|c| c == 'v' || c == 'V');
    let mut it = s.split('.').map(|p| {
        p.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse::<u32>().ok()
    });
    Some((it.next()??, it.next().flatten().unwrap_or(0), it.next().flatten().unwrap_or(0)))
}

/// Finds "key": "value" at or after `from`. Returns the value and the index just past it.
fn json_str_after(text: &str, key: &str, from: usize) -> Option<(String, usize)> {
    let pat = format!("\"{key}\"");
    let i = text.get(from..)?.find(&pat)? + from + pat.len();
    let rest = &text[i..];
    let colon = rest.find(':')?;
    let rest2 = rest[colon + 1..].trim_start();
    let body = rest2.strip_prefix('"')?;
    let mut out = String::new();
    let mut esc = false;
    for (n, ch) in body.char_indices() {
        if esc {
            out.push(ch);
            esc = false;
        } else if ch == '\\' {
            esc = true;
        } else if ch == '"' {
            return Some((out, text.len() - body.len() + n + 1));
        } else {
            out.push(ch);
        }
    }
    None
}

/// Finds "key": 123 at or after `from`.
fn json_num_after(text: &str, key: &str, from: usize) -> Option<u32> {
    let pat = format!("\"{key}\"");
    let i = text.get(from..)?.find(&pat)? + from + pat.len();
    let rest = text[i..].trim_start().strip_prefix(':')?.trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// Accepts "owner/repo" or a full github.com URL and returns "owner/repo".
fn repo_slug(s: &str) -> String {
    let mut t = s.trim().trim_end_matches('/');
    for p in ["https://www.github.com/", "https://github.com/", "http://github.com/", "www.github.com/", "github.com/"] {
        if let Some(r) = t.strip_prefix(p) {
            t = r;
            break;
        }
    }
    t.trim_end_matches(".git").trim_matches('/').to_string()
}

/// One GitHub API call through curl.exe. None if offline, rate-limited or not found.
fn gh_api(url: &str) -> Option<String> {
    let mut c = Command::new("curl.exe");
    c.args([
        "-sL", "-f", "--max-time", "15",
        "-H", "User-Agent: victory-launcher",
        "-H", "Accept: application/vnd.github+json",
        url,
    ])
    .stdin(Stdio::null());
    hide_window(&mut c);
    let out = c.output().ok()?;
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        None
    }
}

fn latest_release(repo: &str) -> Option<(String, String)> {
    let repo = repo_slug(repo);
    if !repo.contains('/') {
        return None;
    }
    let text = gh_api(&format!("https://api.github.com/repos/{repo}/releases/latest"))?;
    let (tag, _) = json_str_after(&text, "tag_name", 0)?;
    let want = format!("/{EXE_ASSET}");
    let mut pos = 0;
    while let Some((u, next)) = json_str_after(&text, "browser_download_url", pos) {
        if u.ends_with(&want) {
            return Some((tag, u));
        }
        pos = next;
    }
    None
}

/// Looks for a newer launcher release. Only checks; never downloads anything.
fn check_release() -> Option<(String, String)> {
    if UPDATE_REPO.trim().is_empty() {
        return None;
    }
    let (tag, url) = latest_release(UPDATE_REPO.trim())?;
    let remote = parse_ver(&tag)?;
    let local = parse_ver(env!("CARGO_PKG_VERSION"))?;
    if remote > local {
        Some((tag, url))
    } else {
        None
    }
}

/// Downloads the release exe, swaps it in and restarts. Can be cancelled while downloading.
/// Never returns on success (it exits after starting the new copy).
fn apply_update(l: &Logger, tag: &str, url: &str, cancel: &AtomicBool) -> Result<(), String> {
    let exe = env::current_exe().map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(exe.with_extension("old")); // left over from the last update
    l.updating(Some(tag.to_string()));
    l.log(format!("Downloading launcher {tag}..."));

    let tmp = exe.with_extension("new");
    let tmp_s = tmp.to_string_lossy().to_string();
    let mut c = Command::new("curl.exe");
    c.args(["-sL", "-f", "--max-time", "300", "-o", &tmp_s, url])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    hide_window(&mut c);
    let mut child = c.spawn().map_err(|e| format!("couldn't start curl.exe ({e})"))?;
    loop {
        if cancel.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("Update cancelled. You're still on v{}.", env!("CARGO_PKG_VERSION")));
        }
        match child.try_wait() {
            Ok(Some(st)) => {
                if !st.success() {
                    let _ = std::fs::remove_file(&tmp);
                    return Err("Download failed (offline?). You're still on the current version.".into());
                }
                break;
            }
            Ok(None) => thread::sleep(Duration::from_millis(150)),
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e.to_string());
            }
        }
    }

    let data = std::fs::read(&tmp).map_err(|e| e.to_string())?;
    if data.len() < 500_000 || !data.starts_with(b"MZ") {
        let _ = std::fs::remove_file(&tmp);
        return Err("Downloaded file doesn't look like a Windows exe. Nothing was changed.".into());
    }
    drop(data);

    let old = exe.with_extension("old");
    let _ = std::fs::remove_file(&old);
    std::fs::rename(&exe, &old)
        .map_err(|e| format!("can't move the running exe ({e}); is it in a read-only folder?"))?;
    if let Err(e) = std::fs::rename(&tmp, &exe) {
        let _ = std::fs::rename(&old, &exe); // roll back
        return Err(format!("can't put the new exe in place ({e})"));
    }
    Command::new(&exe)
        .spawn()
        .map_err(|e| format!("updated, but couldn't restart ({e}); open it again"))?;
    std::process::exit(0);
}

/// Parses GitHub's fork list into (full_name, clone_url, stars).
fn parse_forks(text: &str) -> Vec<(String, String, u32)> {
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some((name, next)) = json_str_after(text, "full_name", pos) {
        let clone = json_str_after(text, "clone_url", next).map(|x| x.0);
        let stars = json_num_after(text, "stargazers_count", next);
        if let (Some(c), Some(s)) = (clone, stars) {
            out.push((name, c, s));
        }
        pos = next;
    }
    out
}

/// Forks of the official VIctory repo, most stars first.
fn list_forks() -> Result<Vec<(String, String, u32)>, String> {
    let slug = repo_slug(REPO_URL);
    let url = format!("https://api.github.com/repos/{slug}/forks?sort=stargazers&per_page=100");
    let text = gh_api(&url).ok_or("Couldn't reach GitHub for the fork list (offline, or GitHub's rate limit).")?;
    let mut v = parse_forks(&text);
    v.sort_by(|a, b| b.2.cmp(&a.2));
    if v.is_empty() {
        Err("No forks found.".into())
    } else {
        Ok(v)
    }
}

// ---------- first-launch game finder ----------

fn tokens(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(String::from)
        .collect()
}

/// "GTA 6", "gta6", "GTA_VI", "Grand Theft Auto VI" ... but not "GTA Vice City".
fn looks_like_gta6(name: &str) -> bool {
    let t = tokens(name);
    if t.iter().any(|x| x == "gta6" || x == "gtavi") {
        return true;
    }
    let is6 = |x: &String| x == "6" || x == "vi";
    t.windows(2).any(|w| w[0] == "gta" && is6(&w[1]))
        || t.windows(4).any(|w| w[0] == "grand" && w[1] == "theft" && w[2] == "auto" && is6(&w[3]))
}

/// Looks for Game.Scarlet.Master.exe (or close) up to 3 folders deep.
fn find_game_exe(root: &Path) -> Option<PathBuf> {
    let mut best: (u8, Option<PathBuf>) = (0, None);
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_lowercase();
            if p.is_dir() {
                if depth < 3 {
                    stack.push((p, depth + 1));
                }
            } else if name.ends_with(".exe") {
                let sc = if name == "game.scarlet.master.exe" {
                    3
                } else if name.contains("scarlet") && name.contains("master") {
                    2
                } else if name.contains("scarlet") {
                    1
                } else {
                    0
                };
                if sc > best.0 {
                    best = (sc, Some(p));
                }
            }
        }
    }
    best.1
}

/// Scans every drive (a few folders deep) for a GTA 6 folder. Best match first.
fn scan_for_game() -> Vec<(PathBuf, Option<PathBuf>)> {
    const SKIP: [&str; 11] = [
        "windows", "$recycle.bin", "system volume information", "appdata", "node_modules",
        ".git", "programdata", "windowsapps", "recovery", "perflogs", "target",
    ];
    let start = Instant::now();
    let mut found: Vec<(PathBuf, Option<PathBuf>, i32)> = Vec::new();
    let mut visited = 0usize;
    for letter in b'A'..=b'Z' {
        if found.len() >= 8 || start.elapsed() > Duration::from_secs(30) {
            break;
        }
        let root = PathBuf::from(format!("{}:\\", letter as char));
        if !root.exists() {
            continue;
        }
        let mut stack = vec![(root, 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            if found.len() >= 8 || visited > 80_000 || start.elapsed() > Duration::from_secs(30) {
                break;
            }
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let Ok(ft) = e.file_type() else { continue };
                if !ft.is_dir() {
                    continue;
                }
                let name = e.file_name().to_string_lossy().to_string();
                let lname = name.to_lowercase();
                if SKIP.contains(&lname.as_str()) {
                    continue;
                }
                visited += 1;
                let path = e.path();
                if looks_like_gta6(&name) {
                    let exe = find_game_exe(&path);
                    let mut score = -(depth as i32);
                    if lname.contains("xbox") {
                        score += 3;
                    }
                    if let Some(x) = &exe {
                        score += 10;
                        let n = x.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                        if n == "game.scarlet.master.exe" {
                            score += 5;
                        }
                    }
                    found.push((path, exe, score));
                    continue; // don't dig inside a match
                }
                if depth < 3 {
                    stack.push((path, depth + 1));
                }
            }
        }
    }
    found.sort_by(|a, b| b.2.cmp(&a.2));
    found.into_iter().map(|(p, e, _)| (p, e)).collect()
}

// ---------- Xbox controller (XInput) ----------

#[derive(Clone, Copy, PartialEq)]
enum PadCmd {
    Up,
    Down,
    Left,
    Right,
    A,
    B,
}

#[cfg(windows)]
fn read_pad(slot: u32) -> Option<(u16, i16, i16)> {
    use windows_sys::Win32::UI::Input::XboxController::{XInputGetState, XINPUT_STATE};
    let mut st: XINPUT_STATE = unsafe { std::mem::zeroed() };
    let r = unsafe { XInputGetState(slot, &mut st) };
    if r == 0 {
        Some((st.Gamepad.wButtons, st.Gamepad.sThumbLX, st.Gamepad.sThumbLY))
    } else {
        None
    }
}

#[cfg(not(windows))]
fn read_pad(_slot: u32) -> Option<(u16, i16, i16)> {
    None
}

struct Pad {
    slot: Option<u32>,
    last_scan: Option<Instant>,
    next_fire: [Option<Instant>; 4], // up, down, left, right (for hold-to-repeat)
    prev_a: bool,
    prev_b: bool,
}

impl Pad {
    fn new() -> Self {
        Self { slot: None, last_scan: None, next_fire: [None; 4], prev_a: false, prev_b: false }
    }

    fn release_all(&mut self) {
        self.next_fire = [None; 4];
        self.prev_a = false;
        self.prev_b = false;
    }

    fn poll(&mut self) -> Vec<PadCmd> {
        const UP: u16 = 0x0001;
        const DOWN: u16 = 0x0002;
        const LEFT: u16 = 0x0004;
        const RIGHT: u16 = 0x0008;
        const A: u16 = 0x1000;
        const B: u16 = 0x2000;
        const DEAD: i16 = 16000;

        let now = Instant::now();
        if self.slot.is_none() {
            // Looking for a controller is slowish, so only do it now and then.
            if let Some(t) = self.last_scan {
                if now.duration_since(t) < Duration::from_millis(1500) {
                    return Vec::new();
                }
            }
            self.last_scan = Some(now);
            self.slot = (0..4u32).find(|s| read_pad(*s).is_some());
            if self.slot.is_none() {
                return Vec::new();
            }
        }
        let Some((b, lx, ly)) = self.slot.and_then(read_pad) else {
            self.slot = None; // unplugged
            self.release_all();
            return Vec::new();
        };

        let dirs = [
            b & UP != 0 || ly > DEAD,
            b & DOWN != 0 || ly < -DEAD,
            b & LEFT != 0 || lx < -DEAD,
            b & RIGHT != 0 || lx > DEAD,
        ];
        let cmds = [PadCmd::Up, PadCmd::Down, PadCmd::Left, PadCmd::Right];
        let mut out = Vec::new();
        for i in 0..4 {
            if dirs[i] {
                match self.next_fire[i] {
                    None => {
                        out.push(cmds[i]);
                        self.next_fire[i] = Some(now + Duration::from_millis(400));
                    }
                    Some(t) if now >= t => {
                        out.push(cmds[i]);
                        self.next_fire[i] = Some(now + Duration::from_millis(130));
                    }
                    _ => {}
                }
            } else {
                self.next_fire[i] = None;
            }
        }
        let a = b & A != 0;
        let bb = b & B != 0;
        if a && !self.prev_a {
            out.push(PadCmd::A);
        }
        if bb && !self.prev_b {
            out.push(PadCmd::B);
        }
        self.prev_a = a;
        self.prev_b = bb;
        out
    }
}

/// Things VIctory can't work around, shown plainly at the top of the window.
fn hard_blocker() -> Option<String> {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        if !is_x86_feature_detected!("avx2") {
            return Some("This CPU doesn't support AVX2, which VIctory needs, so VIctory can't run on this machine.".into());
        }
    }
    None
}

// ---------- saved settings ----------

/// Preferred spot: next to the exe. Fallback (e.g. exe sits somewhere read-only): %APPDATA%.
fn settings_paths() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            v.push(dir.join("victory-launcher.settings.txt"));
        }
    }
    if let Ok(a) = env::var("APPDATA") {
        v.push(PathBuf::from(a).join("victory-launcher").join("settings.txt"));
    }
    v
}

/// Pulls game_dir out of an existing victory.toml (single or double quoted).
fn game_dir_from_toml(install: &Path) -> Option<String> {
    let text = std::fs::read_to_string(install.join("victory.toml")).ok()?;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("game_dir") {
            let (_, v) = t.split_once('=')?;
            let v = v.trim().trim_matches(|c| c == '\'' || c == '"');
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

// ---------- GUI ----------
 
const BG_JPG: &[u8] = include_bytes!("../assets/bg.jpg");
const ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

const PINK: Color32 = Color32::from_rgb(255, 60, 160);
const ORANGE: Color32 = Color32::from_rgb(255, 160, 70);
const PURPLE: Color32 = Color32::from_rgb(120, 60, 200);
const TEXT: Color32 = Color32::from_rgb(248, 238, 255);

#[derive(Clone)]
enum Job {
    Install,
    Launch,
    Recompile,
    CheckUpdates,
    Fidelity,
    Tool(Vec<String>),
}

#[derive(Clone, Copy)]
enum ToolKind {
    Config,
    Census,
    ShaderInfo,
    Inspect,
    Translate,
    LibExports,
}

#[derive(Clone, Default)]
struct Tools {
    census_missing: bool,
    census_strict: bool,
    si_verbose: bool,
    si_disasm: bool,
    si_effects: bool,
    in_imports: bool,
    in_exports: bool,
    tr_validate: bool,
    tr_list: bool,
    tr_cache: bool,
    tr_pipelines: bool,
    tr_jobs: String,
    lib: String,
    lib_list: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum DK {
    Flag,
    Text,
    Dir,
    File,
}

struct Dbg {
    env: &'static str,
    kind: DK,
    group: &'static str,
    hint: &'static str,
    help: &'static str,
    diag: bool, // only exists in the diagnostics build
}

/// Every switch from the "Debugging" table of VIctory's README (VICTORY_D3D12_WARP is the
/// CPU rendering checkbox), plus VICTORY_WINDOW_MAX.
const DBG: &[Dbg] = &[
    Dbg { env: "VICTORY_LOG", kind: DK::Text, group: "Logging & inspection", hint: "victory_loader=trace,info", help: "Debug and trace output. Format: target=level,... (for example victory_loader=trace,info).", diag: true },
    Dbg { env: "VICTORY_STACKS", kind: DK::Text, group: "Logging & inspection", hint: "20,60", help: "Logs every thread's stack at those seconds.", diag: true },
    Dbg { env: "VICTORY_WATCH", kind: DK::Text, group: "Logging & inspection", hint: "<rva>,<rva>", help: "Logs a title u32 whenever it changes.", diag: true },
    Dbg { env: "VICTORY_POKE", kind: DK::Text, group: "Logging & inspection", hint: "<rva>:<byte>,...", help: "Writes a title byte twice a second (a hang watchdog's tick, say).", diag: true },
    Dbg { env: "VICTORY_KEYS", kind: DK::Text, group: "Logging & inspection", hint: "30:Enter,35:X", help: "Presses keys at those seconds, focused or not.", diag: true },
    Dbg { env: "VICTORY_CRASH_BREAKPOINTS", kind: DK::Flag, group: "Logging & inspection", hint: "", help: "Appends first-chance breakpoints to crashes.log, including ones a handler may recover from.", diag: true },
    Dbg { env: "VICTORY_CRASH_SAVE", kind: DK::Text, group: "Logging & inspection", hint: "<rva>:<len>,...", help: "Saves title memory to the cache folder on a crash.", diag: true },
    Dbg { env: "VICTORY_CAPTURE", kind: DK::Dir, group: "Capture & dumps", hint: "folder for frames", help: "Saves presented frames (powers of two, or the frame list below).", diag: true },
    Dbg { env: "VICTORY_CAPTURE_FRAMES", kind: DK::Text, group: "Capture & dumps", hint: "frame list", help: "Which frames to capture instead of powers of two.", diag: true },
    Dbg { env: "VICTORY_DUMP_TARGETS", kind: DK::Flag, group: "Capture & dumps", hint: "", help: "With the capture options: also saves every render target of those frames.", diag: true },
    Dbg { env: "VICTORY_CAPTURE_WORLD", kind: DK::Text, group: "Capture & dumps", hint: "offset list", help: "With capture: also saves the frames at these offsets from the first frame that ran 500 draws (the world's first; its number depends on how fast the title loaded).", diag: true },
    Dbg { env: "VICTORY_DUMP_WRITERS", kind: DK::Text, group: "Capture & dumps", hint: "<shader hash>,...", help: "With the capture options: also the textures a pipeline containing a listed shader hash writes (the first frame it runs), and a log line for its buffers.", diag: true },
    Dbg { env: "VICTORY_PEEK", kind: DK::Text, group: "Capture & dumps", hint: "<hex address>[:<bytes>],...", help: "In listed frames, logs those bytes of title memory after each submission. Listed frames also log small targets, table view words, small buffers a draw reads, and 1D/3D textures a dispatch writes.", diag: true },
    Dbg { env: "VICTORY_D3D12_DEBUG", kind: DK::Flag, group: "GPU / D3D12", hint: "", help: "Host D3D12 debug layer.", diag: true },
    Dbg { env: "VICTORY_D3D12_GBV", kind: DK::Flag, group: "GPU / D3D12", hint: "", help: "With the debug layer: GPU-based validation (bad descriptor use is reported, not faulted; slow).", diag: true },
    Dbg { env: "VICTORY_D3D12_DRED", kind: DK::Flag, group: "GPU / D3D12", hint: "", help: "On a GPU failure, logs the allocation hit and the commands in flight.", diag: true },
    Dbg { env: "VICTORY_GPU_TIMING", kind: DK::Flag, group: "GPU / D3D12", hint: "", help: "Used with VICTORY_SKIP_PIPELINES: each list of a submission is run and timed on its own (slow). Slow lists are logged with their slowest commands, and a device removal names the list it happened in.", diag: true },
    Dbg { env: "VICTORY_SKIP_PIPELINES", kind: DK::Text, group: "GPU / D3D12", hint: "<16-digit shader hash>,...", help: "Skips host pipeline creation and omits draws and dispatches (indirect ones too) when the pipeline contains a listed shader hash.", diag: true },
    Dbg { env: "VICTORY_TRACE_SHADERS", kind: DK::Text, group: "GPU / D3D12", hint: "<shader hash>,...", help: "With DRED: every draw and dispatch of a listed shader is logged with what it binds (the first 500, all of them in capture frames).", diag: true },
    Dbg { env: "VICTORY_PIPELINE_LOG", kind: DK::File, group: "Pipelines & shaders", hint: "log file", help: "A line per title pipeline created (key, shaders, state), first used, and made or loaded. translate --cache --pipelines writes the last kind too.", diag: true },
    Dbg { env: "VICTORY_PREBUILD_KEYS", kind: DK::File, group: "Pipelines & shaders", hint: "output file", help: "translate --cache --pipelines makes nothing and lists each pack record's key, shaders and state (or why it is skipped).", diag: true },
    Dbg { env: "VICTORY_SHADER_LOOP_LIMIT", kind: DK::Text, group: "Pipelines & shaders", hint: "n", help: "Translated shader loops stop after n iterations per lane instead of 2^20 (they get their own shader cache entries). If a lower n makes world frames much faster, loops hitting the limit are what makes them slow.", diag: true },
    Dbg { env: "VICTORY_AUDIO_CAPTURE", kind: DK::File, group: "Audio", hint: "output .wav", help: "Records what the title plays (our process only).", diag: true },
    Dbg { env: "VICTORY_XMA_DUMP", kind: DK::Dir, group: "Audio", hint: "folder", help: "Saves the first 32 XMA voices' context and input.", diag: true },
    Dbg { env: "VICTORY_WINDOW_MAX", kind: DK::Text, group: "Window", hint: "1920x1080", help: "Limits the title's top-level window to that bounding box. It scales the displayed image only; the console render resolution doesn't change. Works in any build.", diag: false },
];

struct App {
    install_dir: String,
    game_dir: String,
    title_exe: String,
    cpu_render: bool,
    show_log: bool,
    log: Vec<String>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    busy: bool,
    bg: egui::TextureHandle,
    last_saved: String,
    behind: Option<u32>,
    console_s: bool,
    fidelityfx_dir: String,
    installing_tools: bool,
    updating_launcher: Option<String>,
    had_settings_file: bool,
    detect: Detect,
    pad: Pad,
    dbg: Vec<String>,
    dbg_force_diag: bool,
    unimpl: u8,
    strict: bool,
    title_args: String,
    banner: Option<String>,
    update_offer: Option<(String, String)>,
    update_cancel: Arc<AtomicBool>,
    show_settings: bool,
    forks: Option<Result<Vec<(String, String, u32)>, String>>,
    forks_loading: bool,
    victory_repo: String,
    ui_zoom: f32,
    custom_link: String,
    custom_link_error: String,
    confirm_source: Option<(String, String)>,
    setup_review: Option<SetupReview>,
    runtimes: Vec<(String, String)>,
    runtime_msg: String,
    checkout_ok: bool,
    scripts_key: String,
    scripts: Vec<String>,
    fork_rows: Vec<(String, String, Option<u32>)>,
    tools: Tools,
}

/// First-launch "is this your game?" flow.
enum Detect {
    Idle,
    Scanning,
    Confirm { cands: Vec<(String, String)>, idx: usize },
    NotFound,
}

fn glass(alpha: u8) -> egui::Frame {
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(14, 6, 34, alpha))
        .stroke(egui::Stroke::new(1.5_f32, PINK))
        .corner_radius(14)
        .inner_margin(14)
}

fn apply_theme(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.override_text_color = Some(TEXT);
    v.panel_fill = Color32::TRANSPARENT;
    v.extreme_bg_color = Color32::from_rgba_unmultiplied(8, 3, 20, 230); // text boxes
    v.selection.bg_fill = PINK;
    v.selection.stroke = egui::Stroke::new(1.0_f32, Color32::WHITE);
    v.hyperlink_color = ORANGE;
    let r = egui::CornerRadius::same(8);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = r;
    }
    v.widgets.inactive.bg_fill = Color32::from_rgb(52, 22, 92);
    v.widgets.inactive.weak_bg_fill = Color32::from_rgb(52, 22, 92);
    v.widgets.inactive.bg_stroke = egui::Stroke::new(1.0_f32, PURPLE);
    v.widgets.hovered.bg_fill = Color32::from_rgb(120, 34, 120);
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(120, 34, 120);
    v.widgets.hovered.bg_stroke = egui::Stroke::new(1.5_f32, PINK);
    v.widgets.active.bg_fill = PINK;
    v.widgets.active.weak_bg_fill = PINK;
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(10.0, 8.0);
        s.spacing.button_padding = egui::vec2(14.0, 6.0);
    });
}

/// One full-width row: fixed label, text box that stretches, fixed Browse button.
fn path_row(ui: &mut egui::Ui, label: &str, value: &mut String) -> bool {
    let mut clicked = false;
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(72.0, 26.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.label(label);
            },
        );
        let w = (ui.available_width() - 72.0 - ui.spacing().item_spacing.x).max(60.0);
        ui.add_sized([w, 26.0], egui::TextEdit::singleline(value));
        clicked = ui.add_sized([72.0, 26.0], egui::Button::new("Browse")).clicked();
    });
    clicked
}

/// Little hand-drawn console icon button (X = black tower, S = white box).
fn console_icon(ui: &mut egui::Ui, selected: bool, series_s: bool, tip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(44.0, 44.0), egui::Sense::click());
    let p = ui.painter();
    let bg = if selected {
        Color32::from_rgba_unmultiplied(255, 60, 160, 70)
    } else if resp.hovered() {
        Color32::from_white_alpha(28)
    } else {
        Color32::from_black_alpha(100)
    };
    let edge = if selected { PINK } else { PURPLE };
    p.rect_filled(rect, 8, bg);
    p.rect_stroke(rect, 8, egui::Stroke::new(if selected { 2.0_f32 } else { 1.0_f32 }, edge), egui::StrokeKind::Inside);

    if resp.has_focus() {
        p.rect_stroke(rect, 8, egui::Stroke::new(2.5_f32, ORANGE), egui::StrokeKind::Inside);
    }
    let c = rect.center() + egui::vec2(0.0, -5.0);
    if series_s {
        let r = egui::Rect::from_center_size(c, egui::vec2(15.0, 25.0));
        p.rect_filled(r, 3, Color32::from_rgb(242, 242, 247));
        p.rect_stroke(r, 3, egui::Stroke::new(1.0_f32, Color32::from_gray(160)), egui::StrokeKind::Inside);
        p.circle_filled(egui::pos2(c.x, r.min.y + 8.0), 4.5, Color32::from_rgb(30, 30, 36));
    } else {
        let r = egui::Rect::from_center_size(c, egui::vec2(15.0, 29.0));
        p.rect_filled(r, 3, Color32::from_rgb(18, 18, 22));
        p.rect_stroke(r, 3, egui::Stroke::new(1.0_f32, Color32::from_gray(95)), egui::StrokeKind::Inside);
        p.circle_stroke(egui::pos2(c.x, r.min.y + 8.0), 4.5, egui::Stroke::new(1.5_f32, Color32::from_rgb(110, 220, 110)));
    }
    p.text(
        egui::pos2(rect.center().x, rect.max.y - 7.0),
        egui::Align2::CENTER_CENTER,
        if series_s { "S" } else { "X" },
        egui::FontId::proportional(11.0),
        TEXT,
    );
    resp.on_hover_text(tip)
}

fn big_button(text: &str, fill: Color32, text_color: Color32) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).size(14.0).strong().color(text_color))
        .fill(fill)
        .stroke(egui::Stroke::new(1.0_f32, Color32::from_white_alpha(70)))
        .min_size(egui::vec2(118.0, 34.0))
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        apply_theme(&cc.egui_ctx);
        let img = image::load_from_memory(BG_JPG).expect("bg").to_rgba8();
        let size = [img.width() as usize, img.height() as usize];
        let bg = cc.egui_ctx.load_texture(
            "bg",
            egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()),
            egui::TextureOptions::LINEAR,
        );
        let home = env::var("USERPROFILE").unwrap_or_else(|_| "C:\\".into());
        let (tx, rx) = channel();
        let mut app = Self {
            install_dir: format!("{home}\\victory-src"),
            game_dir: String::new(),
            title_exe: String::new(),
            cpu_render: true, // safe default: real GPU can hang / reset the driver
            show_log: false, // opens by itself when a job starts
            log: vec!["Pick your game folder, then hit Install.".into()],
            tx,
            rx,
            busy: false,
            bg,
            last_saved: String::new(),
            behind: None,
            console_s: false,
            fidelityfx_dir: String::new(),
            installing_tools: false,
            updating_launcher: None,
            had_settings_file: false,
            detect: Detect::Idle,
            pad: Pad::new(),
            dbg: vec![String::new(); DBG.len()],
            dbg_force_diag: false,
            unimpl: 0,
            strict: false,
            title_args: String::new(),
            tools: Tools::default(),
            banner: None,
            update_offer: None,
            update_cancel: Arc::new(AtomicBool::new(false)),
            show_settings: false,
            forks: None,
            forks_loading: false,
            victory_repo: REPO_URL.to_string(),
            ui_zoom: 1.0,
            custom_link: String::new(),
            custom_link_error: String::new(),
            confirm_source: None,
            setup_review: None,
            runtimes: Vec::new(),
            runtime_msg: String::new(),
            checkout_ok: false,
            scripts_key: String::new(),
            scripts: Vec::new(),
            fork_rows: vec![("Marvisak/VIctory (official)".into(), REPO_URL.into(), None)],
        };
        app.load_settings();

        if let Some(b) = hard_blocker() {
            app.banner = Some(b);
        }
        // Startup: install anything missing automatically, then quietly check for VIctory updates.
        refresh_paths();
        let install = PathBuf::from(app.install_dir.trim());
        let l = Logger { tx: app.tx.clone(), ctx: cc.egui_ctx.clone() };
        // First launch (no settings file next to the exe): look for the game on every drive,
        // even if a game dir is already known (from victory.toml), because the exe is still unknown.
        if !app.had_settings_file && cfg!(windows) {
            app.detect = Detect::Scanning;
            let l2 = l.clone();
            thread::spawn(move || {
                let res = scan_for_game()
                    .into_iter()
                    .map(|(f, e)| {
                        (
                            f.to_string_lossy().to_string(),
                            e.map(|x| x.to_string_lossy().to_string()).unwrap_or_default(),
                        )
                    })
                    .collect();
                l2.detected(res);
            });
        }
        thread::spawn(move || {
            if let Some((tag, url)) = check_release() {
                l.offer(tag, url);
            }
            if prereqs_missing() {
                l.started();
                let ok = match ensure_prereqs(&l) {
                    Ok(()) => {
                        l.log("== Everything needed is installed. ==");
                        true
                    }
                    Err(e) => {
                        l.log(format!("[FAIL] {e}"));
                        false
                    }
                };
                l.tools_done(ok);
            }
            if let Ok(n) = fetch_and_count(&install) {
                l.behind(n);
            }
        });
        app
    }

    fn settings_string(&self) -> String {
        let mut out = format!(
            "game_dir={}\ntitle_exe={}\ninstall_dir={}\ncpu_render={}\nconsole={}\nfidelityfx_dir={}\n",
            self.game_dir,
            self.title_exe,
            self.install_dir,
            self.cpu_render,
            if self.console_s { "series-s" } else { "series-x" },
            self.fidelityfx_dir
        );
        out.push_str(&format!(
            "force_diag={}\nunimpl={}\nstrict={}\ntitle_args={}\n",
            self.dbg_force_diag, self.unimpl, self.strict, self.title_args
        ));
        out.push_str(&format!("victory_repo={}\n", self.victory_repo));
        for (key, exe) in &self.runtimes {
            out.push_str(&format!("runtime.{}={}\n", key, exe));
        }
        out.push_str(&format!("ui_zoom={}\n", self.ui_zoom));
        for (d, v) in DBG.iter().zip(&self.dbg) {
            if !v.is_empty() {
                out.push_str(&format!("dbg.{}={}\n", d.env, v));
            }
        }
        out
    }

    fn save_settings(&self, snap: &str) {
        for p in settings_paths() {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if std::fs::write(&p, snap).is_ok() {
                return;
            }
        }
    }

    fn load_settings(&mut self) {
        let found = settings_paths().into_iter().find_map(|p| std::fs::read_to_string(p).ok());
        self.had_settings_file = found.is_some();
        if let Some(text) = found {
            for line in text.lines() {
                if let Some((k, v)) = line.split_once('=') {
                    match k {
                        "game_dir" => self.game_dir = v.to_string(),
                        "title_exe" => self.title_exe = v.to_string(),
                        "install_dir" if !v.is_empty() => self.install_dir = v.to_string(),
                        "cpu_render" => self.cpu_render = v != "false",
                        "console" => self.console_s = v == "series-s",
                        "fidelityfx_dir" => self.fidelityfx_dir = v.to_string(),
                        "force_diag" => self.dbg_force_diag = v == "true",
                        "unimpl" => self.unimpl = v.parse().unwrap_or(0).min(2),
                        "strict" => self.strict = v == "true",
                        "title_args" => self.title_args = v.to_string(),
                        "ui_zoom" => self.ui_zoom = v.parse::<f32>().unwrap_or(1.0).clamp(0.6, 1.8),
                        "victory_repo" => {
                            if !v.is_empty() {
                                self.victory_repo = v.to_string();
                            }
                        }
                        _ if k.starts_with("runtime.") => self.runtimes.push((k[8..].to_string(), v.to_string())),
                        _ if k.starts_with("dbg.") => {
                            if let Some(i) = DBG.iter().position(|d| d.env == &k[4..]) {
                                self.dbg[i] = v.to_string();
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        // Fall back to whatever an earlier install wrote into victory.toml.
        if self.game_dir.is_empty() {
            if let Some(g) = game_dir_from_toml(Path::new(&self.install_dir)) {
                self.game_dir = g;
            }
        }
        if !self.game_dir.is_empty() {
            if self.title_exe.is_empty() {
                self.guess_exe();
            }
            self.log = vec!["Restored your last settings.".into()];
        }
        self.last_saved = self.settings_string();
    }

    fn guess_exe(&mut self) {
        let Ok(rd) = std::fs::read_dir(&self.game_dir) else { return };
        let mut exes: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().map(|x| x.eq_ignore_ascii_case("exe")).unwrap_or(false))
            .collect();
        exes.sort();
        let pick = exes
            .iter()
            .find(|p| {
                let n = p.file_name().unwrap().to_string_lossy().to_lowercase();
                n.contains("gta") || n.contains("title")
            })
            .or(exes.first());
        if let Some(p) = pick {
            self.title_exe = p.to_string_lossy().to_string();
        }
    }

    fn start(&mut self, ctx: &egui::Context, job: Job) {
        // A source with its own setup has its own program to start. Look for it automatically,
        // then fall back to the setup review and the manual Browse in Settings.
        if matches!(job, Job::Launch) && !is_official(&self.victory_repo) {
            let url = self.victory_repo.clone();
            let install = PathBuf::from(self.install_dir.trim());
            if !checkout_matches(&install, &url) {
                self.log.push("This folder doesn't have the selected source yet. Press Install / Update first.".into());
                self.show_log = true;
                return;
            }
            if !scan_scripts(&install).is_empty() {
                let known = self
                    .runtime_for(&url)
                    .filter(|p| p.is_file())
                    .or_else(|| find_runtime(&url));
                match known {
                    Some(exe) => {
                        self.remember_runtime(&url, Some(exe.clone()));
                        self.start_runtime(&exe);
                    }
                    None => {
                        self.log.push("Couldn't find this source's program to start. Run the setup (Review and run setup), then press Launch again, or set the program in Settings with Browse.".into());
                        self.show_log = true;
                        self.open_setup_review();
                        self.show_settings = true;
                    }
                }
                return;
            }
        }
        if !matches!(job, Job::CheckUpdates | Job::Fidelity | Job::Tool(_)) && self.game_dir.trim().is_empty() {
            self.log.push("[!] Select your game directory first.".into());
            return;
        }
        self.busy = true;
        self.show_log = true;
        let l = Logger { tx: self.tx.clone(), ctx: ctx.clone() };
        let install = PathBuf::from(self.install_dir.trim());
        let game = PathBuf::from(self.game_dir.trim());
        let title = PathBuf::from(self.title_exe.trim());
        let diag = self.need_diag();
        let opts = self.run_opts();
        let log_env = self.dbg_value("VICTORY_LOG");
        thread::spawn(move || {
            let r = match job {
                Job::Install => install_all(&l, &install, &game, diag, opts.series_s, &opts.fx, &opts.repo),
                Job::Launch => launch(&l, &install, &game, &title, &opts),
                Job::Recompile => {
                    // The README's recipe: translate every shader into the cache, then the pipelines.
                    let mut a = vec!["translate".to_string(), "--cache".to_string(), "--pipelines".to_string()];
                    a.extend(translate_paths(&game, &title));
                    run_tool(&l, &install, &game, diag, a, &log_env)
                }
                Job::CheckUpdates => check_updates(&l, &install),
                Job::Fidelity => ensure_fidelityfx(&l, true).map(|p| l.fx_dir(p)),
                Job::Tool(a) => run_tool(&l, &install, &game, diag, a, &log_env),
            };
            match r {
                Ok(()) => l.done(true),
                Err(e) => {
                    l.log(format!("[FAIL] {e}"));
                    l.done(false);
                }
            }
        });
    }
}

impl App {
    /// Whether the diagnostics build is needed: CPU rendering, a forced toggle, or any option
    /// that only exists in that build.
    fn need_diag(&self) -> bool {
        self.cpu_render
            || self.dbg_force_diag
            || DBG.iter().zip(&self.dbg).any(|(d, v)| d.diag && !v.trim().is_empty())
    }

    fn dbg_value(&self, env: &str) -> String {
        DBG.iter()
            .position(|d| d.env == env)
            .map(|i| self.dbg[i].trim().to_string())
            .unwrap_or_default()
    }

    fn debug_envs(&self) -> Vec<(String, String)> {
        DBG.iter()
            .zip(&self.dbg)
            .filter(|(_, v)| !v.trim().is_empty())
            .map(|(d, v)| {
                let val = if d.kind == DK::Flag { "1".to_string() } else { v.trim().to_string() };
                (d.env.to_string(), val)
            })
            .collect()
    }

    fn run_opts(&self) -> RunOpts {
        RunOpts {
            cpu: self.cpu_render,
            diag: self.need_diag(),
            series_s: self.console_s,
            fx: self.fidelityfx_dir.trim().to_string(),
            envs: self.debug_envs(),
            unimpl: self.unimpl,
            strict: self.strict,
            title_args: self.title_args.clone(),
            repo: self.victory_repo.clone(),
        }
    }

    /// Builds the `victory ...` argument list for one of the tool buttons.
    fn tool_args(&mut self, k: ToolKind) -> Option<Vec<String>> {
        let t = self.tools.clone();
        let game = PathBuf::from(self.game_dir.trim());
        let exe = PathBuf::from(self.title_exe.trim());
        let g = game.to_string_lossy().to_string();
        let needs_game = !matches!(k, ToolKind::LibExports);
        if needs_game && g.is_empty() {
            self.log.push("[!] Select your game directory first.".into());
            return None;
        }
        let mut a: Vec<String>;
        match k {
            ToolKind::Config => a = vec!["config".into()],
            ToolKind::Census => {
                a = vec!["census".into(), g];
                if t.census_missing {
                    a.push("--missing".into());
                }
                if t.census_strict {
                    a.push("--strict".into());
                }
            }
            ToolKind::ShaderInfo => {
                a = vec!["shader-info".into()];
                a.extend(translate_paths(&game, &exe));
                if t.si_verbose {
                    a.push("--verbose".into());
                }
                if t.si_disasm {
                    a.push("--disasm".into());
                }
                if t.si_effects {
                    a.push("--effects".into());
                }
            }
            ToolKind::Inspect => {
                if !exe.is_file() {
                    self.log.push("[!] Pick the game exe first.".into());
                    return None;
                }
                a = vec!["inspect".into(), exe.to_string_lossy().to_string()];
                if t.in_imports {
                    a.push("--imports".into());
                }
                if t.in_exports {
                    a.push("--exports".into());
                }
            }
            ToolKind::Translate => {
                a = vec!["translate".into()];
                a.extend(translate_paths(&game, &exe));
                if t.tr_cache {
                    a.push("--cache".into());
                }
                if t.tr_validate {
                    a.push("--validate".into());
                }
                if t.tr_pipelines {
                    a.push("--pipelines".into());
                }
                if t.tr_list {
                    a.push("--list".into());
                }
                let j = t.tr_jobs.trim();
                if !j.is_empty() {
                    match j.parse::<u32>() {
                        Ok(n) if n > 0 => {
                            a.push("--jobs".into());
                            a.push(n.to_string());
                        }
                        _ => {
                            self.log.push("[!] --jobs needs a positive number.".into());
                            return None;
                        }
                    }
                }
            }
            ToolKind::LibExports => {
                if t.lib.trim().is_empty() {
                    self.log.push("[!] Pick an import .lib first.".into());
                    return None;
                }
                a = vec!["lib-exports".into(), t.lib.trim().to_string()];
                if t.lib_list {
                    a.push("--list".into());
                }
            }
        }
        Some(a)
    }

    /// The collapsible Debug section under the main buttons.
    fn debug_menu(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let dim = Color32::from_rgb(210, 195, 235);
        egui::CollapsingHeader::new(RichText::new("Debug").size(16.0).strong().color(ORANGE))
            .default_open(false)
            .show(ui, |ui| {
                ui.label(
                    RichText::new(
                        "These are VIctory's own debug switches. Any option set here uses its diagnostics build \
                         (built automatically). Hover a name to see what it does.",
                    )
                    .size(11.0)
                    .color(dim),
                );
                ui.checkbox(&mut self.dbg_force_diag, "Always use the diagnostics build");

                ui.add_space(4.0);
                ui.label(RichText::new("Run flags").strong().color(PINK));
                ui.horizontal(|ui| {
                    ui.label(RichText::new("--unimplemented").monospace().size(11.0));
                    egui::ComboBox::from_id_salt("unimpl")
                        .selected_text(match self.unimpl {
                            1 => "trap",
                            2 => "zero",
                            _ => "default",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.unimpl, 0, "default");
                            ui.selectable_value(&mut self.unimpl, 1, "trap");
                            ui.selectable_value(&mut self.unimpl, 2, "zero");
                        });
                    ui.checkbox(&mut self.strict, RichText::new("--strict").monospace().size(11.0));
                });
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(190.0, 24.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.label(RichText::new("title args (after --)").monospace().size(11.0));
                        },
                    );
                    let w = (ui.available_width() - 4.0).max(60.0);
                    ui.add_sized([w, 24.0], egui::TextEdit::singleline(&mut self.title_args));
                });
                ui.label(RichText::new("--console is the X / S icons above.").size(11.0).color(dim));

                let mut last_group = "";
                for i in 0..DBG.len() {
                    let d = &DBG[i];
                    if d.group != last_group {
                        last_group = d.group;
                        ui.add_space(6.0);
                        ui.label(RichText::new(d.group).strong().color(PINK));
                        if d.group == "GPU / D3D12" {
                            ui.checkbox(
                                &mut self.cpu_render,
                                RichText::new("VICTORY_D3D12_WARP (CPU rendering)").monospace().size(11.0),
                            )
                            .on_hover_text("Host device on the software adapter. Slow, but it cannot reset the driver.");
                        }
                    }
                    match d.kind {
                        DK::Flag => {
                            let mut on = !self.dbg[i].is_empty();
                            let r = ui
                                .checkbox(&mut on, RichText::new(d.env).monospace().size(11.0))
                                .on_hover_text(d.help);
                            if r.changed() {
                                self.dbg[i] = if on { "1".to_string() } else { String::new() };
                            }
                            if r.gained_focus() {
                                r.scroll_to_me(None);
                            }
                        }
                        _ => {
                            ui.horizontal(|ui| {
                                ui.allocate_ui_with_layout(
                                    egui::vec2(190.0, 24.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.label(RichText::new(d.env).monospace().size(11.0)).on_hover_text(d.help);
                                    },
                                );
                                let browse = d.kind != DK::Text;
                                let w = (ui.available_width() - if browse { 76.0 } else { 4.0 }).max(60.0);
                                let r = ui.add_sized(
                                    [w, 24.0],
                                    egui::TextEdit::singleline(&mut self.dbg[i]).hint_text(d.hint),
                                );
                                if r.gained_focus() {
                                    r.scroll_to_me(None);
                                }
                                if browse && ui.add_sized([68.0, 24.0], egui::Button::new("Browse")).clicked() {
                                    let picked = if d.kind == DK::Dir {
                                        rfd::FileDialog::new().pick_folder()
                                    } else {
                                        rfd::FileDialog::new().save_file()
                                    };
                                    if let Some(p) = picked {
                                        self.dbg[i] = p.to_string_lossy().to_string();
                                    }
                                }
                            });
                        }
                    }
                }

                // ----- the other `victory` commands -----
                ui.add_space(8.0);
                ui.label(RichText::new("Tools (output goes to the log)").strong().color(PINK));
                let busy = self.busy;
                let mut run: Option<ToolKind> = None;

                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(!busy, egui::Button::new("config")).on_hover_text("victory config: check your paths").clicked() {
                        run = Some(ToolKind::Config);
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut self.tools.census_missing, RichText::new("--missing").monospace().size(11.0));
                    ui.checkbox(&mut self.tools.census_strict, RichText::new("--strict").monospace().size(11.0));
                    if ui.add_enabled(!busy, egui::Button::new("census")).on_hover_text("victory census <game dir>").clicked() {
                        run = Some(ToolKind::Census);
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut self.tools.si_verbose, RichText::new("--verbose").monospace().size(11.0));
                    ui.checkbox(&mut self.tools.si_disasm, RichText::new("--disasm").monospace().size(11.0));
                    ui.checkbox(&mut self.tools.si_effects, RichText::new("--effects").monospace().size(11.0));
                    if ui.add_enabled(!busy, egui::Button::new("shader-info")).on_hover_text("victory shader-info on the shader pack, exe and DLLs").clicked() {
                        run = Some(ToolKind::ShaderInfo);
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut self.tools.in_imports, RichText::new("--imports").monospace().size(11.0));
                    ui.checkbox(&mut self.tools.in_exports, RichText::new("--exports").monospace().size(11.0));
                    if ui.add_enabled(!busy, egui::Button::new("inspect")).on_hover_text("victory inspect <game exe>").clicked() {
                        run = Some(ToolKind::Inspect);
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut self.tools.tr_cache, RichText::new("--cache").monospace().size(11.0));
                    ui.checkbox(&mut self.tools.tr_pipelines, RichText::new("--pipelines").monospace().size(11.0));
                    ui.checkbox(&mut self.tools.tr_validate, RichText::new("--validate").monospace().size(11.0));
                    ui.checkbox(&mut self.tools.tr_list, RichText::new("--list").monospace().size(11.0));
                    ui.label(RichText::new("--jobs").monospace().size(11.0));
                    ui.add(egui::TextEdit::singleline(&mut self.tools.tr_jobs).desired_width(36.0).hint_text("N"));
                    if ui.add_enabled(!busy, egui::Button::new("translate")).on_hover_text("victory translate on the shader pack, exe and DLLs").clicked() {
                        run = Some(ToolKind::Translate);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(RichText::new("lib-exports").monospace().size(11.0));
                    let w = (ui.available_width() - 76.0 - 150.0).max(60.0);
                    ui.add_sized([w, 24.0], egui::TextEdit::singleline(&mut self.tools.lib).hint_text("import .lib"));
                    if ui.add_sized([68.0, 24.0], egui::Button::new("Browse")).clicked() {
                        if let Some(p) = rfd::FileDialog::new().add_filter("Import library", &["lib"]).pick_file() {
                            self.tools.lib = p.to_string_lossy().to_string();
                        }
                    }
                    ui.checkbox(&mut self.tools.lib_list, RichText::new("--list").monospace().size(11.0));
                    if ui.add_enabled(!busy, egui::Button::new("run")).clicked() {
                        run = Some(ToolKind::LibExports);
                    }
                });
                if let Some(k) = run {
                    if let Some(a) = self.tool_args(k) {
                        self.start(ctx, Job::Tool(a));
                    }
                }
            });
    }
}

/// Score for an exe name: "play" programs first, then anything VIctory-branded.
fn name_score(p: &Path, repo: &str) -> i32 {
    let n = p.file_name().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mut s = 0;
    if n.contains("play") {
        s += 3;
    }
    if n.contains("victory") {
        s += 2;
    }
    if !repo.is_empty() && n.contains(repo) {
        s += 1;
    }
    s
}

/// Looks for the program a source's setup installed: exes at the top of per-user folders whose
/// names contain the source's owner (e.g. %LOCALAPPDATA%\DexNom Runtime). Build output in the
/// source folder isn't used, since it isn't configured to run on its own.
fn find_runtime(url: &str) -> Option<PathBuf> {
    let slug = repo_slug(url).to_lowercase();
    let mut parts = slug.split('/');
    let owner = parts.next().unwrap_or("").to_string();
    let repo = parts.next().unwrap_or("").to_string();
    if owner.is_empty() {
        return None;
    }
    let is_exe = |p: &Path| p.is_file() && p.extension().map(|e| e.eq_ignore_ascii_case("exe")).unwrap_or(false);
    let local = PathBuf::from(env::var("LOCALAPPDATA").ok()?);
    let mut best: Option<(i32, PathBuf)> = None;
    for d in std::fs::read_dir(&local).ok()?.flatten() {
        let dn = d.file_name().to_string_lossy().to_lowercase();
        if !dn.contains(&owner) || !d.path().is_dir() {
            continue;
        }
        for f in std::fs::read_dir(d.path()).into_iter().flatten().flatten() {
            let p = f.path();
            if is_exe(&p) {
                let score = name_score(&p, &repo);
                if score > 0 && best.as_ref().map_or(true, |(b, _)| score > *b) {
                    best = Some((score, p));
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

/// Checks whether a repo has VIctory's crates/victory-formats/src/bcpack.rs. Uses raw file
/// hosting rather than the API, so GitHub's API rate limit can't block a real VIctory fork.
/// Ok(false) = the file isn't there.
fn verify_source(url: &str) -> Result<bool, String> {
    let raw = format!(
        "https://raw.githubusercontent.com/{}/HEAD/crates/victory-formats/src/bcpack.rs",
        repo_slug(url)
    );
    let mut c = Command::new("curl.exe");
    c.args(["-s", "-o", "NUL", "-w", "%{http_code}", "--max-time", "15", &raw]).stdin(Stdio::null());
    hide_window(&mut c);
    let out = c.output().map_err(|e| e.to_string())?;
    match String::from_utf8_lossy(&out.stdout).trim() {
        "200" => Ok(true),
        "404" => Ok(false),
        other => Err(format!("GitHub answered {}", if other.is_empty() { "nothing" } else { other })),
    }
}

/// True when the install folder's checkout is the source currently selected in Settings.
fn checkout_matches(install: &Path, url: &str) -> bool {
    if !install.join(".git").exists() {
        return false;
    }
    match git_out(&["config", "--get", "remote.origin.url"], install) {
        Some(origin) => repo_slug(&origin).eq_ignore_ascii_case(&repo_slug(url)),
        None => false,
    }
}

/// True for the official VIctory repo (and anything that resolves to it).
fn is_official(url: &str) -> bool {
    repo_slug(url).eq_ignore_ascii_case(&repo_slug(REPO_URL))
}

/// Accepts "owner/repo" or https://github.com/owner/repo. GitHub owners can't contain dots,
/// which rejects other hosts like "gitlab.com/owner/repo".
fn parse_custom_repo(input: &str) -> Option<String> {
    let slug = repo_slug(input);
    let parts: Vec<&str> = slug.split('/').collect();
    if parts.len() != 2 || parts[0].contains('.') {
        return None;
    }
    let ok = |p: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.');
    if ok(parts[0]) && ok(parts[1]) {
        Some(slug)
    } else {
        None
    }
}

/// Setup-style scripts in a checked-out source folder. These only run after the user reviews
/// them and confirms in Run setup.
fn setup_scripts(install: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(install) else { return Vec::new() };
    let mut v: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            let l = n.to_lowercase();
            let script = l.ends_with(".ps1") || l.ends_with(".cmd") || l.ends_with(".bat") || l.ends_with(".sh");
            let setupish = l.starts_with("setup") || l.starts_with("install");
            (script && setupish).then_some(n)
        })
        .collect();
    v.sort();
    v
}

/// Things a setup script can do that deserve a second look. Matched case-insensitively.
const SETUP_HITS: [&str; 30] = [
    "invoke-webrequest", "invoke-restmethod", "start-process", "remove-item", "copy-item",
    "move-item", "set-content", "out-file", "writealltext", "new-item", "reg add", "reg delete",
    "schtasks", "setx", "netsh", "winget", "curl", "wget", "git ", "cargo ", "-verb runas",
    "http://", "https://", "install-", "choco", "pip ", "npm ", "invoke-expression", "iex ",
    "powershell",
];

/// A setup review: what was read, what the scan found, and whether the user has agreed.
struct SetupReview {
    dir: PathBuf,
    files: Vec<(String, String)>,
    hits: Vec<(String, usize, String)>,
    tools: Vec<(&'static str, bool)>,
    ack: bool,
}

/// Every script file in a source folder, with its full text.
fn scan_scripts(dir: &Path) -> Vec<(String, String)> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut names: Vec<String> = rd
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| {
            let l = n.to_lowercase();
            l.ends_with(".ps1") || l.ends_with(".cmd") || l.ends_with(".bat") || l.ends_with(".sh")
        })
        .collect();
    names.sort();
    names
        .into_iter()
        .filter_map(|n| std::fs::read(dir.join(&n)).ok().map(|b| (n, String::from_utf8_lossy(&b).to_string())))
        .collect()
}

/// Lines in those scripts that match the keyword list.
fn scan_hits(files: &[(String, String)]) -> Vec<(String, usize, String)> {
    let mut out = Vec::new();
    for (name, text) in files {
        for (i, line) in text.lines().enumerate() {
            let l = line.to_lowercase();
            if SETUP_HITS.iter().any(|h| l.contains(h)) {
                out.push((name.clone(), i + 1, line.trim().to_string()));
            }
        }
    }
    out
}

/// Tools the setup will need, checked on this PC right now.
fn tool_checks() -> Vec<(&'static str, bool)> {
    refresh_paths();
    vec![
        ("git", works("git", &["--version"])),
        ("cargo", works("cargo", &["--version"])),
        ("MSVC build tools", have_msvc()),
        ("winget", works("winget", &["--version"])),
    ]
}

impl App {
    fn open_setup_review(&mut self) {
        let dir = PathBuf::from(self.install_dir.trim());
        if !checkout_matches(&dir, &self.victory_repo) {
            self.runtime_msg = "Your install folder still holds a different source. Press Install / Update to switch to this one first.".into();
            return;
        }
        let files = scan_scripts(&dir);
        let hits = scan_hits(&files);
        self.setup_review = Some(SetupReview { dir, files, hits, tools: tool_checks(), ack: false });
    }

    fn runtime_for(&self, url: &str) -> Option<PathBuf> {
        let key = repo_slug(url).to_lowercase();
        self.runtimes.iter().find(|(k, _)| *k == key).map(|(_, v)| PathBuf::from(v))
    }

    fn remember_runtime(&mut self, url: &str, exe: Option<PathBuf>) {
        let key = repo_slug(url).to_lowercase();
        self.runtimes.retain(|(k, _)| *k != key);
        if let Some(e) = exe {
            self.runtimes.push((key, e.to_string_lossy().to_string()));
        }
    }

    fn start_runtime(&mut self, exe: &Path) {
        let dir = exe.parent().map(Path::to_path_buf).unwrap_or_default();
        match Command::new(exe).current_dir(&dir).spawn() {
            Ok(_) => self.log.push(format!("== Started {} ==", exe.display())),
            Err(e) => self.log.push(format!("[FAIL] couldn't start {}: {e}", exe.display())),
        }
        self.show_log = true;
    }

    /// Runs Setup.cmd, but only if every script still matches what the user reviewed.
    fn start_setup(&mut self, ctx: &egui::Context, dir: PathBuf, reviewed: Vec<(String, String)>) {
        self.show_log = true;
        self.busy = true;
        let l = Logger { tx: self.tx.clone(), ctx: ctx.clone() };
        thread::spawn(move || {
            if scan_scripts(&dir) != reviewed {
                l.log("[FAIL] The setup scripts changed after you reviewed them, so nothing was run. Open Review and run setup again.");
                l.done(false);
                return;
            }
            l.log("== Running Setup.cmd (the scripts you reviewed) ==");
            let ok = run(&l, "cmd.exe", &["/c", "Setup.cmd"], Some(&dir), &[]);
            l.log(if ok { "== Setup finished ==" } else { "== Setup reported an error. See the log. ==" });
            l.done(ok);
        });
    }

    fn setup_review_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let dim = Color32::from_rgb(210, 195, 235);
        let warn = Color32::from_rgb(255, 130, 130);
        let amber = Color32::from_rgb(255, 190, 110);
        let busy = self.busy;
        let mut close = false;
        let mut run_now = false;
        let Some(rv) = self.setup_review.as_mut() else { return };
        glass(235).show(ui, |ui| {
            ui.set_width(ui.available_width());
            // The whole card scrolls, so the decision row at the bottom is always reachable.
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .id_salt("setup_review_scroll")
                .show(ui, |ui| {
                    ui.label(RichText::new("Run setup?").size(24.0).strong().color(ORANGE));
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "Setup scripts can install software, download code, delete or change files, and change \
                             settings on this PC. They came from the source you picked. The launcher didn't write \
                             them and hasn't checked them.",
                        )
                        .size(12.0)
                        .color(warn),
                    );
                    ui.add_space(6.0);
                    ui.label(RichText::new(format!("Folder: {}", rv.dir.display())).monospace().size(11.0));

                    ui.add_space(8.0);
                    ui.label(RichText::new("Tools on this PC").strong().color(PINK));
                    ui.horizontal_wrapped(|ui| {
                        for (name, ok) in &rv.tools {
                            let mark = if *ok { "[ok]" } else { "[missing]" };
                            ui.label(RichText::new(format!("{mark} {name}")).size(11.0).color(if *ok { dim } else { amber }));
                        }
                    });

                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(format!(
                            "{} script file(s) will be read. Open each one below to read the full text.",
                            rv.files.len()
                        ))
                        .size(12.0)
                        .color(dim),
                    );
                    ui.add_space(4.0);

                    egui::CollapsingHeader::new(RichText::new(format!("Risky lines ({})", rv.hits.len())).strong().color(PINK))
                        .id_salt("setup_risky")
                        .default_open(true)
                        .show(ui, |ui| {
                            if rv.hits.is_empty() {
                                ui.label(
                                    RichText::new("Nothing matched the keyword check. That doesn't mean it's safe. Read the scripts.")
                                        .size(11.0)
                                        .color(amber),
                                );
                            }
                            for (file, line, text) in &rv.hits {
                                ui.label(RichText::new(format!("{file}:{line}  {text}")).monospace().size(11.0));
                            }
                        });

                    ui.add_space(4.0);
                    for (name, text) in &rv.files {
                        let lines = text.lines().count();
                        egui::CollapsingHeader::new(RichText::new(format!("{name}  ({lines} lines)")).strong().color(ORANGE))
                            .id_salt(format!("setup-file-{name}"))
                            .default_open(false)
                            .show(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .max_height(240.0)
                                    .id_salt(format!("setup-text-{name}"))
                                    .show(ui, |ui| {
                                        let mut t = text.as_str();
                                        ui.add(
                                            egui::TextEdit::multiline(&mut t)
                                                .font(egui::TextStyle::Monospace)
                                                .desired_width(f32::INFINITY),
                                        );
                                    });
                            });
                    }

                    ui.add_space(12.0);
                    ui.separator();
                    ui.add_space(6.0);
                    ui.label(RichText::new("Read the scripts above, then tick this box to enable Run setup.").size(11.0).color(dim));
                    ui.checkbox(&mut rv.ack, "I've read these scripts and want to run them on this PC");
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(12.0, 8.0);
                        if ui
                            .add_enabled(rv.ack && !busy && !rv.files.is_empty(), big_button("Run setup", PINK, Color32::WHITE))
                            .clicked()
                        {
                            run_now = true;
                        }
                        if ui.add(big_button("Cancel", PURPLE, Color32::WHITE)).clicked() {
                            close = true;
                        }
                    });
                });
        });
        if close {
            self.setup_review = None;
        }
        if run_now {
            if let Some(rv) = self.setup_review.take() {
                self.start_setup(ctx, rv.dir, rv.files);
            }
        }
    }

    /// Official sources apply straight away; anything else needs a confirmation first.
    fn request_source(&mut self, ctx: &egui::Context, url: String, name: String) {
        if is_official(&url) {
            self.victory_repo = url;
            self.log.push(format!("Source set to {name}. Press Install / Update to build it."));
            return;
        }
        // Forks are checked on GitHub first, so a repo that isn't VIctory is never offered.
        self.runtime_msg = format!("Checking {name}…");
        let l = Logger { tx: self.tx.clone(), ctx: ctx.clone() };
        thread::spawn(move || {
            let r = verify_source(&url);
            l.source_checked(url, name, r);
        });
    }

    fn start_update(&mut self, ctx: &egui::Context, tag: String, url: String) {
        self.update_offer = None;
        self.update_cancel.store(false, Ordering::SeqCst);
        let l = Logger { tx: self.tx.clone(), ctx: ctx.clone() };
        let cancel = self.update_cancel.clone();
        thread::spawn(move || {
            if let Err(e) = apply_update(&l, &tag, &url, &cancel) {
                l.updating(None);
                l.log(e);
            }
        });
    }

    fn fetch_forks(&mut self, ctx: &egui::Context) {
        self.forks_loading = true;
        let l = Logger { tx: self.tx.clone(), ctx: ctx.clone() };
        thread::spawn(move || l.forks(list_forks()));
    }

    fn settings_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let dim = Color32::from_rgb(210, 195, 235);
        let mut back = false;
        let mut refresh = false;
        let mut pick: Option<(String, String)> = None;
        let mut link_clicked = false;
        let saved_rt: Option<String> = self.runtime_for(&self.victory_repo).map(|p| p.to_string_lossy().to_string());
        let mut rt_pick: Option<PathBuf> = None;
        let mut rt_auto = false;
        let mut rt_forget = false;
        let mut confirm_yes = false;
        let mut confirm_no = false;
        let install_dir = self.install_dir.trim().to_string();
        let scripts_key = format!("{}|{}", install_dir, self.victory_repo);
        if self.scripts_key != scripts_key {
            self.checkout_ok = checkout_matches(Path::new(&install_dir), &self.victory_repo);
            self.scripts = if is_official(&self.victory_repo) || !self.checkout_ok {
                Vec::new()
            } else {
                setup_scripts(Path::new(&install_dir))
            };
            self.scripts_key = scripts_key;
        }
        let scripts = self.scripts.clone();
        glass(215).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("Settings").size(26.0).strong().color(PINK));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Back").clicked() {
                        back = true;
                    }
                });
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("UI size").strong().color(ORANGE));
                ui.add(egui::Slider::new(&mut self.ui_zoom, 0.7..=1.6).show_value(true));
                if ui.button("Reset").clicked() {
                    self.ui_zoom = 1.0;
                }
            });
            ui.label(
                RichText::new("If the window looks too big or small on a monitor, change this. You can also drag the window edges to resize it.")
                    .size(11.0)
                    .color(dim),
            );
            ui.add_space(6.0);
            ui.label(RichText::new("VIctory source").strong().color(ORANGE));
            ui.label(RichText::new(format!("Using: {}", self.victory_repo)).monospace().size(11.0));
            ui.label(
                RichText::new(
                    "Forks are other people's copies of VIctory. Installing one downloads and builds its code on \
                     your PC, and that build runs it. Only use a fork you trust. The launcher can't vet them.",
                )
                .size(11.0)
                .color(Color32::from_rgb(255, 190, 110)),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Custom link").size(11.0).color(dim));
                ui.add(
                    egui::TextEdit::singleline(&mut self.custom_link)
                        .desired_width(300.0)
                        .hint_text("https://github.com/owner/repo"),
                );
                if ui.add_enabled(!self.busy, egui::Button::new("Use link")).clicked() {
                    link_clicked = true;
                }
            });
            if !self.custom_link_error.is_empty() {
                ui.label(RichText::new(&self.custom_link_error).size(11.0).color(Color32::from_rgb(255, 130, 130)));
            }
            if let Some((_, name)) = &self.confirm_source {
                ui.label(
                    RichText::new(format!(
                        "Use {name}? Its code will be downloaded, built and run on your PC. Nothing about it has been checked."
                    ))
                    .size(11.0)
                    .strong()
                    .color(Color32::from_rgb(255, 130, 130)),
                );
                ui.horizontal(|ui| {
                    if ui.button("Yes, use it").clicked() {
                        confirm_yes = true;
                    }
                    if ui.button("Cancel").clicked() {
                        confirm_no = true;
                    }
                });
            }
            if !is_official(&self.victory_repo) && !self.checkout_ok {
                ui.label(
                    RichText::new("Your install folder still holds a different source. Press Install / Update to switch to this one.")
                        .size(11.0)
                        .color(Color32::from_rgb(255, 190, 110)),
                );
            }
            if !scripts.is_empty() {
                ui.label(
                    RichText::new(format!(
                        "This source has setup scripts: {}. Nothing runs until you open Review and run setup, read the scripts, and confirm.",
                        scripts.join(", ")
                    ))
                    .size(11.0)
                    .color(Color32::from_rgb(255, 190, 110)),
                );
                ui.add_space(6.0);
                ui.columns(2, |cols| {
                    // Left: the program this source starts.
                    cols[0].label(RichText::new("Program to start").strong().color(ORANGE));
                    cols[0].label(
                        RichText::new(saved_rt.clone().unwrap_or_else(|| "Not found yet".to_string()))
                            .monospace()
                            .size(11.0)
                            .color(dim),
                    );
                    cols[0].horizontal_wrapped(|ui| {
                        if ui.add_enabled(!self.busy, egui::Button::new("Find automatically")).clicked() {
                            rt_auto = true;
                        }
                        if ui.button("Browse").clicked() {
                            if let Some(p) = rfd::FileDialog::new().add_filter("Program", &["exe"]).pick_file() {
                                rt_pick = Some(p);
                            }
                        }
                        if saved_rt.is_some() && ui.button("Forget").clicked() {
                            rt_forget = true;
                        }
                    });
                    if !self.runtime_msg.is_empty() {
                        cols[0].label(RichText::new(&self.runtime_msg).size(11.0).color(dim));
                    }

                    // Right: the setup review and the source folder.
                    cols[1].label(RichText::new("Setup").strong().color(ORANGE));
                    cols[1].horizontal_wrapped(|ui| {
                        if ui
                            .add_enabled(!self.busy, egui::Button::new("Review and run setup"))
                            .on_hover_text("Shows the scripts and what they touch. Nothing runs until you confirm.")
                            .clicked()
                        {
                            self.open_setup_review();
                        }
                        if ui.button("Open source folder").clicked() {
                            let _ = Command::new("explorer").arg(&install_dir).spawn();
                        }
                    });
                });
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Forks, most stars first").strong().color(PINK));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add_enabled(!self.forks_loading, egui::Button::new("Refresh")).clicked() {
                        refresh = true;
                    }
                });
            });
            egui::ScrollArea::vertical().max_height(300.0).auto_shrink([false, false]).show(ui, |ui| {
                for (name, url, stars) in &self.fork_rows {
                    let in_use = *url == self.victory_repo;
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(name).monospace().size(11.0));
                        if let Some(st) = stars {
                            ui.label(RichText::new(format!("★ {st}")).size(11.0).color(ORANGE));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if in_use {
                                ui.label(RichText::new("in use").size(11.0).color(dim));
                            } else if ui.add_enabled(!self.busy, egui::Button::new("Use")).clicked() {
                                pick = Some((url.clone(), name.clone()));
                            }
                        });
                    });
                }
                if self.forks_loading {
                    ui.label(RichText::new("Loading forks…").size(11.0).color(dim));
                } else if let Some(Err(e)) = &self.forks {
                    ui.label(RichText::new(e).size(11.0).color(Color32::from_rgb(255, 130, 130)));
                }
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new("Pressing Use only picks the source. Press Install / Update to build it.")
                    .size(11.0)
                    .color(dim),
            );
        });
        if back {
            self.show_settings = false;
        }
        if refresh {
            self.scripts_key.clear();
            self.fetch_forks(ctx);
        }
        if let Some((url, name)) = pick {
            self.request_source(ctx, url, name);
        }
        let url_now = self.victory_repo.clone();
        if rt_auto {
            self.runtime_msg = match find_runtime(&url_now) {
                Some(p) => {
                    let msg = format!("Found it: {}", p.display());
                    self.remember_runtime(&url_now, Some(p));
                    msg
                }
                None => "Couldn't find it automatically. Use Browse to pick the program.".into(),
            };
        }
        if let Some(p) = rt_pick {
            self.runtime_msg = format!("Set to {}", p.display());
            self.remember_runtime(&url_now, Some(p));
        }
        if rt_forget {
            self.runtime_msg = "Forgot the program to start for this source.".into();
            self.remember_runtime(&url_now, None);
        }
        if link_clicked {
            match parse_custom_repo(&self.custom_link) {
                Some(slug) => {
                    self.custom_link_error.clear();
                    let url = format!("https://github.com/{slug}.git");
                    self.request_source(ctx, url, slug);
                }
                None => {
                    self.custom_link_error =
                        "That doesn't look like a GitHub repo. Use owner/repo or https://github.com/owner/repo.".into();
                }
            }
        }
        if confirm_yes {
            if let Some((url, name)) = self.confirm_source.take() {
                self.victory_repo = url;
                self.log.push(format!("Source set to {name}. Press Install / Update to build it."));
            }
        }
        if confirm_no {
            self.confirm_source = None;
        }
    }
}

impl eframe::App for App {
    /// Turns the Xbox controller into keyboard presses egui already understands:
    /// D-pad / left stick = move focus, A = press, B = unfocus.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        if !raw.focused {
            self.pad.release_all(); // never steal controller input while the game window is in front
            return;
        }
        let cmds = self.pad.poll();
        if cmds.is_empty() {
            return;
        }
        let none_focused = ctx.memory(|m| m.focused()).is_none();
        for c in cmds {
            let (key, shift) = match c {
                PadCmd::Up => (egui::Key::ArrowUp, false),
                PadCmd::Down => (egui::Key::ArrowDown, false),
                PadCmd::Left => (egui::Key::Tab, true),
                PadCmd::Right => (egui::Key::Tab, false),
                PadCmd::A => (egui::Key::Enter, false),
                PadCmd::B => (egui::Key::Escape, false),
            };
            // Nothing selected yet: the first press just selects the first (or last) widget.
            let (key, shift) = if none_focused && c != PadCmd::B {
                (egui::Key::Tab, matches!(c, PadCmd::Up | PadCmd::Left))
            } else {
                (key, shift)
            };
            let modifiers = if shift { egui::Modifiers::SHIFT } else { egui::Modifiers::NONE };
            for pressed in [true, false] {
                raw.events.push(egui::Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed,
                    repeat: false,
                    modifiers,
                });
            }
            if none_focused {
                break;
            }
        }
        ctx.request_repaint();
    }

    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        // Keep polling the controller: quick when one is connected, lazy when not.
        let focused = ctx.input(|i| i.focused);
        let ms = if !focused {
            1000 // not in front: the controller is ignored anyway
        } else if self.pad.slot.is_some() {
            33 // connected pad: keep input responsive
        } else {
            200 // looking for a pad
        };
        ctx.request_repaint_after(Duration::from_millis(ms));

        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Line(s) => {
                    self.log.push(s);
                    if self.log.len() > 5000 {
                        self.log.drain(..1000);
                    }
                }
                Msg::Behind(n) => self.behind = Some(n),
                Msg::FxDir(p) => self.fidelityfx_dir = p,
                Msg::Banner(s) => self.banner = Some(s),
                Msg::Offer(t, u) => self.update_offer = Some((t, u)),
                Msg::SourceChecked(url, name, r) => match r {
                    Ok(true) => {
                        self.confirm_source = Some((url, name));
                        self.runtime_msg.clear();
                    }
                    Ok(false) => {
                        self.runtime_msg = format!("{name} doesn't have VIctory's crates folder, so it can't be built. Pick another source.");
                    }
                    Err(e) => {
                        self.runtime_msg = format!("Couldn't check {name} ({e}). Try again in a moment.");
                    }
                },
                Msg::Forks(r) => {
                    let mut rows: Vec<(String, String, Option<u32>)> =
                        vec![("Marvisak/VIctory (official)".into(), REPO_URL.into(), None)];
                    if let Ok(list) = &r {
                        for (n, u, st) in list {
                            rows.push((n.clone(), u.clone(), Some(*st)));
                        }
                    }
                    self.fork_rows = rows;
                    self.forks = Some(r);
                    self.forks_loading = false;
                }
                Msg::Updating(t) => self.updating_launcher = t,
                Msg::Detected(v) => {
                    // Only act if the user hasn't already skipped the screen.
                    if matches!(self.detect, Detect::Scanning) {
                        self.detect = if v.is_empty() {
                            Detect::NotFound
                        } else {
                            Detect::Confirm { cands: v, idx: 0 }
                        };
                    }
                }
                Msg::Started => {
                    self.busy = true;
                    self.installing_tools = true;
                }
                Msg::ToolsDone(ok) => {
                    self.busy = false;
                    self.installing_tools = false;
                    self.show_log = !ok; // clean screen on success, log open on failure
                    if !ok {
                        self.log.push("-- tools setup stopped. Fix the error above, then restart the app. --".into());
                    }
                }
                Msg::Done(ok) => {
                    self.busy = false;
                    self.log.push(if ok { "-- done --".into() } else { "-- stopped --".into() });
                }
            }
        }

        // Autosave settings whenever something changed.
        let snap = self.settings_string();
        if snap != self.last_saved {
            self.save_settings(&snap);
            self.last_saved = snap;
        }

        // Background art, painted first so everything else sits on top.
        let screen = ctx.screen_rect();
        // UI size (Settings): handy if a monitor's scaling makes everything look too big.
        if (ctx.zoom_factor() - self.ui_zoom).abs() > 0.001 {
            ctx.set_zoom_factor(self.ui_zoom);
        }
        let log_h = (screen.height() * 0.16).clamp(70.0, 220.0);
        let aspect = screen.width() / screen.height().max(1.0);
        let uv = if aspect >= 1.0 {
            let h = 1.0 / aspect;
            egui::Rect::from_min_max(egui::pos2(0.0, (1.0 - h) / 2.0), egui::pos2(1.0, (1.0 + h) / 2.0))
        } else {
            egui::Rect::from_min_max(egui::pos2((1.0 - aspect) / 2.0, 0.0), egui::pos2((1.0 + aspect) / 2.0, 1.0))
        };
        ctx.layer_painter(egui::LayerId::background()).image(
            self.bg.id(),
            screen,
            uv,
            Color32::WHITE,
        );

        // Bottom: log (toggleable) + disclaimer.
        egui::TopBottomPanel::bottom("bottom")
            .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 8)))
            .show(ctx, |ui| {
                if self.show_log && !self.installing_tools {
                    glass(215).inner_margin(10).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .stick_to_bottom(true)
                            .max_height(log_h)
                            .min_scrolled_height(log_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                for line in &self.log {
                                    ui.label(RichText::new(line).monospace().size(12.0));
                                }
                            });
                    });
                    ui.add_space(6.0);
                }
                ui.vertical_centered(|ui| {
                    egui::Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(0, 0, 0, 150))
                        .corner_radius(8)
                        .inner_margin(egui::Margin::symmetric(10, 3))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("This app isn't affiliated with VIctory or Rockstar Games.")
                                    .size(11.0)
                                    .color(Color32::from_rgb(210, 195, 235)),
                            );
                        });
                });
            });

        // Top: controls card over the sky.
        egui::CentralPanel::default()
            .frame(egui::Frame::new().inner_margin(12))
            .show(ctx, |ui| {
                if self.updating_launcher.is_none() && self.update_offer.is_some() {
                    let (tag, url) = self.update_offer.clone().unwrap_or_default();
                    let sub_col = Color32::from_rgb(210, 195, 235);
                    let mut act = 0u8;
                    ui.add_space((ui.available_height() * 0.1).clamp(16.0, 80.0));
                    ui.vertical_centered(|ui| {
                        glass(225).show(ui, |ui| {
                            ui.set_width((ui.available_width() - 30.0).clamp(220.0, 440.0));
                            ui.vertical_centered(|ui| {
                                ui.label(RichText::new("Update available").size(24.0).strong().color(ORANGE));
                                ui.label(
                                    RichText::new(format!("Version {tag} is out. You're on v{}.", env!("CARGO_PKG_VERSION")))
                                        .size(13.0)
                                        .color(sub_col),
                                );
                                ui.label(
                                    RichText::new("Nothing changes unless you press Update now. The launcher restarts when it's done.")
                                        .size(11.0)
                                        .color(sub_col),
                                );
                                ui.add_space(10.0);
                                ui.add_space(12.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = egui::vec2(12.0, 8.0);
                                    if ui.add(big_button("Update now", PINK, Color32::WHITE)).clicked() {
                                        act = 1;
                                    }
                                    if ui.add(big_button("Not now", PURPLE, Color32::WHITE)).clicked() {
                                        act = 2;
                                    }
                                });
                            });
                        });
                    });
                    match act {
                        1 => self.start_update(ctx, tag, url),
                        2 => self.update_offer = None,
                        _ => {}
                    }
                    return;
                }
                if self.installing_tools || self.updating_launcher.is_some() {
                    // Splash: nothing clickable, just tell people what's going on.
                    let last = self.log.last().cloned().unwrap_or_default();
                    let last: String = last.chars().take(70).collect();
                    let (title, sub) = match &self.updating_launcher {
                        Some(t) => (
                            format!("Updating launcher to {t}\u{2026}"),
                            "Downloading the new version. The launcher restarts by itself.".to_string(),
                        ),
                        None => (
                            "Installing required tools\u{2026}".to_string(),
                            "First-time setup. This can take a few minutes, and Windows may ask for permission.".to_string(),
                        ),
                    };
                    ui.add_space((ui.available_height() * 0.1).clamp(16.0, 80.0));
                    ui.vertical_centered(|ui| {
                        glass(225).show(ui, |ui| {
                            ui.set_width((ui.available_width() - 30.0).clamp(220.0, 400.0));
                            ui.vertical_centered(|ui| {
                                ui.add(egui::Spinner::new().size(40.0).color(PINK));
                                ui.add_space(8.0);
                                ui.label(RichText::new(title).size(24.0).strong().color(ORANGE));
                                ui.label(
                                    RichText::new(sub)
                                        .size(12.0)
                                        .color(Color32::from_rgb(210, 195, 235)),
                                );
                                ui.add_space(6.0);
                                ui.label(RichText::new(last).monospace().size(11.0).weak());
                                if self.updating_launcher.is_some() {
                                    ui.add_space(6.0);
                                    if ui.add(big_button("Cancel", PURPLE, Color32::WHITE)).clicked() {
                                        self.update_cancel.store(true, Ordering::SeqCst);
                                    }
                                }
                            });
                        });
                    });
                    return;
                }
                if !matches!(self.detect, Detect::Idle) {
                    #[derive(PartialEq)]
                    enum Act {
                        None,
                        Proceed,
                        Manual,
                        Next,
                    }
                    let mut act = Act::None;
                    let cur = match &self.detect {
                        Detect::Confirm { cands, idx } => Some((cands[*idx].clone(), cands.len(), *idx)),
                        _ => None,
                    };
                    let sub_col = Color32::from_rgb(210, 195, 235);
                    ui.add_space((ui.available_height() * 0.1).clamp(16.0, 80.0));
                    ui.vertical_centered(|ui| {
                        glass(225).show(ui, |ui| {
                            ui.set_width((ui.available_width() - 30.0).clamp(220.0, 470.0));
                            ui.vertical_centered(|ui| match &self.detect {
                                Detect::Scanning => {
                                    ui.add(egui::Spinner::new().size(40.0).color(PINK));
                                    ui.add_space(8.0);
                                    ui.label(RichText::new("Looking for your game\u{2026}").size(24.0).strong().color(ORANGE));
                                    ui.label(RichText::new("Searching your drives for GTA 6 (Xbox).").size(12.0).color(sub_col));
                                    ui.add_space(8.0);
                                    if ui.add(big_button("Enter manually", PURPLE, Color32::WHITE)).clicked() {
                                        act = Act::Manual;
                                    }
                                }
                                Detect::Confirm { .. } => {
                                    if let Some(((folder, exe), n, i)) = &cur {
                                        ui.label(RichText::new("Found your game?").size(24.0).strong().color(ORANGE));
                                        ui.add_space(10.0);
                                        ui.label(RichText::new("Folder").size(11.0).color(sub_col));
                                        ui.label(RichText::new(folder.as_str()).monospace().size(11.0));
                                        ui.add_space(8.0);
                                        ui.label(RichText::new("Game exe").size(11.0).color(sub_col));
                                        let exe_txt = if exe.is_empty() { "(not found, you can pick it next)" } else { exe.as_str() };
                                        ui.label(RichText::new(exe_txt).monospace().size(11.0));
                                        ui.add_space(14.0);
                                        ui.horizontal_wrapped(|ui| {
                                            ui.spacing_mut().item_spacing = egui::vec2(10.0, 8.0);
                                            if ui.add(big_button("Proceed", PINK, Color32::WHITE)).clicked() {
                                                act = Act::Proceed;
                                            }
                                            if ui.add(big_button("Not it? Enter manually", PURPLE, Color32::WHITE)).clicked() {
                                                act = Act::Manual;
                                            }
                                            if *n > 1 {
                                                let label = format!("Next match ({}/{})", i + 1, n);
                                                if ui.add(big_button(&label, PURPLE, Color32::WHITE)).clicked() {
                                                    act = Act::Next;
                                                }
                                            }
                                        });
                                    }
                                }
                                Detect::NotFound => {
                                    ui.label(RichText::new("Couldn't find it automatically").size(22.0).strong().color(ORANGE));
                                    ui.label(RichText::new("No GTA 6 folder turned up. You can pick it yourself on the next screen.").size(12.0).color(sub_col));
                                    ui.add_space(8.0);
                                    if ui.add(big_button("Enter manually", PURPLE, Color32::WHITE)).clicked() {
                                        act = Act::Manual;
                                    }
                                }
                                Detect::Idle => {}
                            });
                        });
                    });
                    match act {
                        Act::Proceed => {
                            if let Some(((f, e), _, _)) = cur {
                                self.game_dir = f;
                                self.title_exe = e;
                                if self.title_exe.is_empty() {
                                    self.guess_exe();
                                }
                            }
                            self.detect = Detect::Idle;
                        }
                        Act::Manual => self.detect = Detect::Idle,
                        Act::Next => {
                            if let Detect::Confirm { cands, idx } = &mut self.detect {
                                *idx = (*idx + 1) % cands.len();
                            }
                        }
                        Act::None => {}
                    }
                    return;
                }
                if self.show_settings {
                    if self.setup_review.is_some() {
                        self.setup_review_card(ui, ctx);
                    } else {
                        self.settings_card(ui, ctx);
                    }
                    return;
                }
                let mut warn: Vec<String> = Vec::new();
                if let Some(m) = &self.banner {
                    warn.push(m.clone());
                }
                if !self.game_dir.trim().is_empty() && !Path::new(self.game_dir.trim()).is_dir() {
                    warn.push("Your saved game folder isn't there anymore. Pick it again with Browse.".into());
                }
                for w in warn {
                    glass(235).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new(w).size(12.0).strong().color(Color32::from_rgb(255, 130, 130)));
                    });
                    ui.add_space(6.0);
                }
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                glass(205).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("VIctory").size(28.0).strong().color(PINK));
                        ui.label(RichText::new("Launcher").size(28.0).strong().color(ORANGE));
                        ui.label(RichText::new(format!("v{}", env!("CARGO_PKG_VERSION"))).size(12.0).color(Color32::from_rgb(210, 195, 235)));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.checkbox(&mut self.show_log, "Show log");
                            if ui.button("Settings").clicked() {
                                self.show_settings = !self.show_settings;
                self.scripts_key.clear();
                                if self.show_settings && self.forks.is_none() && !self.forks_loading {
                                    self.fetch_forks(ctx);
                                }
                            }
                            if ui.button("Copy log").on_hover_text("Copy the whole log to the clipboard").clicked() {
                                ctx.copy_text(self.log.join("\n"));
                            }
                            let can = !self.busy;
                            if ui.add_enabled(can, egui::Button::new("Check updates")).clicked() {
                                self.start(ctx, Job::CheckUpdates);
                            }
                        });
                    });
                    ui.label(
                        RichText::new("Unofficial helper for Marvisak/VIctory. Bring your own game files.")
                            .small()
                            .color(Color32::from_rgb(210, 195, 235)),
                    );
                    ui.add_space(6.0);

                    if path_row(ui, "Game dir", &mut self.game_dir) {
                        if let Some(p) = rfd::FileDialog::new().set_title("Select your game directory").pick_folder() {
                            self.game_dir = p.to_string_lossy().to_string();
                            self.guess_exe();
                        }
                    }
                    if path_row(ui, "Game exe", &mut self.title_exe) {
                        let mut d = rfd::FileDialog::new().add_filter("Executable", &["exe"]);
                        if !self.game_dir.is_empty() {
                            d = d.set_directory(&self.game_dir);
                        }
                        if let Some(p) = d.pick_file() {
                            self.title_exe = p.to_string_lossy().to_string();
                        }
                    }
                    if path_row(ui, "Install to", &mut self.install_dir) {
                        if let Some(p) = rfd::FileDialog::new().pick_folder() {
                            self.install_dir = p.to_string_lossy().to_string();
                        }
                    }

                    if self.console_s {
                        if path_row(ui, "FidelityFX", &mut self.fidelityfx_dir) {
                            if let Some(p) = rfd::FileDialog::new()
                                .set_title("FidelityFX SDK: Kits/FidelityFX/signedbin")
                                .pick_folder()
                            {
                                self.fidelityfx_dir = p.to_string_lossy().to_string();
                            }
                        }
                        ui.label(
                            RichText::new("Filled in automatically (downloaded from AMD). Or point it at your own signedbin folder.")
                                .size(11.0)
                                .color(Color32::from_rgb(210, 195, 235)),
                        );
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut self.cpu_render, "CPU rendering (VICTORY_D3D12_WARP=1)")
                            .on_hover_text(
                                "Slow, but can't crash your GPU driver. Uses the diagnostics build, \
                                 since the README lists this variable under diagnostics.",
                            );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            match self.behind {
                                Some(0) => {
                                    ui.label(RichText::new("VIctory is up to date").small().color(Color32::from_rgb(140, 230, 170)));
                                }
                                Some(n) => {
                                    ui.label(RichText::new(format!("Update available ({n} new)")).small().strong().color(ORANGE));
                                }
                                None => {}
                            }
                        });
                    });
                    ui.add_space(6.0);

                    ui.horizontal(|ui| {
                        ui.add_enabled_ui(!self.busy, |ui| {
                            if ui.add(big_button("Install / Update", PINK, Color32::WHITE)).clicked() {
                                self.start(ctx, Job::Install);
                            }
                            if ui.add(big_button("Launch", ORANGE, Color32::from_rgb(30, 10, 40))).clicked() {
                                self.start(ctx, Job::Launch);
                            }
                            if ui.add(big_button("Recompile shaders", PURPLE, Color32::WHITE)).clicked() {
                                self.start(ctx, Job::Recompile);
                            }
                        });
                        if self.busy {
                            ui.spinner();
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if console_icon(ui, !self.console_s, false, "Xbox Series X mode (default)").clicked() {
                                self.console_s = false;
                            }
                            if console_icon(ui, self.console_s, true, "Xbox Series S mode").clicked() {
                                self.console_s = true;
                                if self.fidelityfx_dir.trim().is_empty() && !self.busy {
                                    self.start(ctx, Job::Fidelity); // grabs AMD's upscaler DLL automatically
                                }
                            }
                        });
                    });
                    ui.add_space(6.0);
                    self.debug_menu(ui, ctx);
                });
                });
            });
    }
}

fn main() -> eframe::Result {
    let icon = image::load_from_memory(ICON_PNG).expect("icon").to_rgba8();
    let (w, h) = (icon.width(), icon.height());
    let viewport = egui::ViewportBuilder::default()
        .with_title("VIctory Launcher")
        .with_inner_size([680.0, 510.0])
        .with_resizable(true)
        .with_min_inner_size([680.0, 510.0])
        .with_icon(egui::IconData { rgba: icon.into_raw(), width: w, height: h });
    let opts = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("VIctory Launcher", opts, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(parse_ver("v0.4.1"), Some((0, 4, 1)));
        assert_eq!(parse_ver("1.2"), Some((1, 2, 0)));
        assert_eq!(parse_ver("V2.0.0-beta"), Some((2, 0, 0)));
        assert!(parse_ver("v0.4.1") > parse_ver("0.4.0"));
        assert!(parse_ver("v0.10.0") > parse_ver("0.9.9"));
        assert_eq!(parse_ver("nightly"), None);
    }

    #[test]
    fn github_json() {
        let pretty = "{\n  \"url\": \"x\",\n  \"tag_name\": \"v0.5.0\",\n  \"assets\": [\n    {\n      \"name\": \"notes.txt\",\n      \"browser_download_url\": \"https://github.com/o/r/releases/download/v0.5.0/notes.txt\"\n    },\n    {\n      \"name\": \"victory-launcher.exe\",\n      \"browser_download_url\": \"https://github.com/o/r/releases/download/v0.5.0/victory-launcher.exe\"\n    }\n  ]\n}";
        let (tag, _) = json_str_after(pretty, "tag_name", 0).unwrap();
        assert_eq!(tag, "v0.5.0");
        let mut pos = 0;
        let mut urls = vec![];
        while let Some((u, n)) = json_str_after(pretty, "browser_download_url", pos) {
            urls.push(u);
            pos = n;
        }
        assert_eq!(urls.len(), 2);
        assert!(urls[1].ends_with("/victory-launcher.exe"));
        let compact = "{\"tag_name\":\"v1.0.0\",\"body\":\"a \\\"quoted\\\" word\"}";
        assert_eq!(json_str_after(compact, "tag_name", 0).unwrap().0, "v1.0.0");
        assert_eq!(json_str_after(compact, "body", 0).unwrap().0, "a \"quoted\" word");
    }

    #[test]
    fn gta6_names() {
        for yes in ["GTA 6", "gta6", "GTA_VI_Xbox", "GTA 6 Xbox Series", "Grand Theft Auto VI", "gta-6-xbox-dump"] {
            assert!(looks_like_gta6(yes), "{yes}");
        }
        for no in ["GTA Vice City", "GTA V", "GTA San Andreas", "Games", "gta5 enhanced", "Steam"] {
            assert!(!looks_like_gta6(no), "{no}");
        }
    }

    #[test]
    fn repo_slugs() {
        assert_eq!(repo_slug("tkmnzk/VIctory-Launcher"), "tkmnzk/VIctory-Launcher");
        assert_eq!(repo_slug("https://github.com/tkmnzk/VIctory-Launcher"), "tkmnzk/VIctory-Launcher");
        assert_eq!(repo_slug("https://github.com/tkmnzk/VIctory-Launcher/"), "tkmnzk/VIctory-Launcher");
        assert_eq!(repo_slug("github.com/a/b.git"), "a/b");
        assert_eq!(repo_slug(" https://www.github.com/a/b "), "a/b");
    }

    #[test]
    fn arg_splitting() {
        assert_eq!(split_args("  -a  b "), vec!["-a", "b"]);
        assert_eq!(split_args("--name \"two words\" x"), vec!["--name", "two words", "x"]);
        assert!(split_args("   ").is_empty());
    }

    #[test]
    fn debug_table_is_sane() {
        let mut seen = std::collections::HashSet::new();
        for d in DBG {
            assert!(d.env.starts_with("VICTORY_"), "{}", d.env);
            assert!(seen.insert(d.env), "duplicate {}", d.env);
            assert!(!d.help.is_empty());
        }
        assert_eq!(DBG.len(), 25);
    }

    #[test]
    fn fork_list() {
        let text = "[{\"full_name\":\"a/b\",\"owner\":{\"login\":\"a\",\"html_url\":\"x\"},\"clone_url\":\"https://github.com/a/b.git\",\"stargazers_count\":5},{\"full_name\":\"c/d\",\"clone_url\":\"https://github.com/c/d.git\",\"stargazers_count\":12}]";
        let v = parse_forks(text);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0], ("a/b".to_string(), "https://github.com/a/b.git".to_string(), 5));
        assert_eq!(v[1].2, 12);
    }

    #[test]
    fn custom_links() {
        assert_eq!(parse_custom_repo("owner/repo"), Some("owner/repo".into()));
        assert_eq!(parse_custom_repo("https://github.com/owner/repo.git"), Some("owner/repo".into()));
        assert_eq!(parse_custom_repo("github.com/a-b/c_d.e/"), Some("a-b/c_d.e".into()));
        assert_eq!(parse_custom_repo("https://gitlab.com/owner/repo"), None);
        assert_eq!(parse_custom_repo("gitlab.com/owner/repo"), None);
        assert_eq!(parse_custom_repo("justaword"), None);
        assert_eq!(parse_custom_repo("a/b/c"), None);
        assert!(is_official("https://github.com/Marvisak/VIctory.git"));
        assert!(!is_official("https://github.com/DexNom/VIctory.git"));
    }

    #[test]
    fn finds_exe() {
        let root = std::env::temp_dir().join("vl_test_gta6");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Content/bin")).unwrap();
        std::fs::write(root.join("launcher.exe"), b"x").unwrap();
        std::fs::write(root.join("Content/bin/Game.Scarlet.Master.exe"), b"x").unwrap();
        let f = find_game_exe(&root).unwrap();
        assert!(f.to_string_lossy().ends_with("Game.Scarlet.Master.exe"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
