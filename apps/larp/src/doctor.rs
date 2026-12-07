//! `larp doctor`: checks the local runtime layout, the cache/data folders and
//! the pipeline cache folder, and prints PASS/WARN/FAIL with a one-line fix.
//! Read-only: no user file is changed. The only write is an empty probe file,
//! removed at once, to see whether a folder is writable.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::ziplogs::decode_text;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Level {
    Pass,
    Warn,
    Fail,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Level::Pass => "PASS",
            Level::Warn => "WARN",
            Level::Fail => "FAIL",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Check {
    pub name: &'static str,
    pub level: Level,
    pub detail: String,
    pub fix: Option<String>,
}

impl Check {
    fn pass(name: &'static str, detail: impl Into<String>) -> Self {
        Check {
            name,
            level: Level::Pass,
            detail: detail.into(),
            fix: None,
        }
    }

    fn warn(name: &'static str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Check {
            name,
            level: Level::Warn,
            detail: detail.into(),
            fix: Some(fix.into()),
        }
    }

    fn fail(name: &'static str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Check {
            name,
            level: Level::Fail,
            detail: detail.into(),
            fix: Some(fix.into()),
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Report {
    pub checks: Vec<Check>,
}

impl Report {
    fn push(&mut self, check: Check) {
        self.checks.push(check);
    }

    fn counts(&self) -> (usize, usize, usize) {
        let count = |level| self.checks.iter().filter(|c| c.level == level).count();
        (count(Level::Pass), count(Level::Warn), count(Level::Fail))
    }

    fn failed(&self) -> bool {
        self.checks.iter().any(|c| c.level == Level::Fail)
    }

    pub fn exit_code(&self) -> i32 {
        i32::from(self.failed())
    }

    pub fn print(&self) {
        for check in &self.checks {
            println!(
                "{:<5} {:<26} {}",
                check.level.as_str(),
                check.name,
                crate::ziplogs::sanitize_text(&check.detail)
            );
            if let Some(fix) = &check.fix {
                println!("      fix: {}", crate::ziplogs::sanitize_text(fix));
            }
        }
        let (pass, warn, fail) = self.counts();
        println!();
        println!("{pass} passed, {warn} warnings, {fail} failed");
    }

    pub fn json(&self) -> String {
        let checks: Vec<String> = self
            .checks
            .iter()
            .map(|c| {
                let fix = c
                    .fix
                    .as_ref()
                    .map_or_else(|| "null".to_owned(), |f| {
                        format!("\"{}\"", json_escape(&crate::ziplogs::sanitize_text(f)))
                    });
                format!(
                    "{{\"name\":\"{}\",\"status\":\"{}\",\"detail\":\"{}\",\"fix\":{}}}",
                    json_escape(c.name),
                    c.level.as_str().to_ascii_lowercase(),
                    json_escape(&crate::ziplogs::sanitize_text(&c.detail)),
                    fix
                )
            })
            .collect();
        let (pass, warn, fail) = self.counts();
        format!(
            "{{\"ok\":{},\"pass\":{pass},\"warn\":{warn},\"fail\":{fail},\"checks\":[{}]}}",
            !self.failed(),
            checks.join(",")
        )
    }
}

fn json_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Everything a check reads, gathered from the environment once.
#[derive(Debug)]
pub(crate) struct Layout {
    pub exe: PathBuf,
    pub bin: PathBuf,
    pub root: PathBuf,
    pub game_dir: Option<PathBuf>,
    pub cache_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_from_env: bool,
    pub data_from_env: bool,
    pub shader_replace: larp_gpu::shader_replace::Configured,
    pub pipeline_env: Option<PathBuf>,
    pub dlss_env: Option<PathBuf>,
    pub fsr_env: Option<PathBuf>,
    pub sdl_env: Option<PathBuf>,
}

impl Layout {
    fn new(exe: PathBuf, cli_game: Option<PathBuf>, cfg: larp_core::Config) -> Self {
        let exe = std::path::absolute(&exe).unwrap_or(exe);
        let bin = exe
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let root = bin
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map_or_else(|| bin.clone(), Path::to_path_buf);
        let env_path = |key: &str| {
            std::env::var_os(key)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let cli_game = cli_game.filter(|p| !p.as_os_str().is_empty());
        let game_dir = cli_game.or(cfg.game_dir);
        Layout {
            exe,
            bin,
            root,
            game_dir,
            cache_dir: cfg.cache_dir,
            data_dir: cfg.data_dir,
            cache_from_env: std::env::var_os("LARP_CACHE_DIR").is_some_and(|v| !v.is_empty()),
            data_from_env: std::env::var_os("LARP_DATA_DIR").is_some_and(|v| !v.is_empty()),
            shader_replace: larp_gpu::shader_replace::configured(),
            pipeline_env: env_path("LARP_PIPELINE_CACHE_DIR"),
            dlss_env: env_path("LARP_DLSS_PATH"),
            fsr_env: env_path("LARP_FSR_PATH"),
            sdl_env: env_path("LARP_SDL_PATH"),
        }
    }
}

pub fn run(game_dir: Option<PathBuf>, json: bool) -> Result<i32> {
    let exe = std::env::current_exe().context("locating larp.exe")?;
    let cfg = larp_core::Config::load()?;
    let layout = Layout::new(exe, game_dir, cfg);
    let report = inspect(&layout);
    if json {
        println!("{}", report.json());
    } else {
        report.print();
    }
    Ok(report.exit_code())
}

fn inspect(layout: &Layout) -> Report {
    let mut report = Report::default();
    report.push(check_exe_location(layout));
    report.push(check_shader_replace(layout));
    report.push(check_d3d12(layout));
    report.push(check_dlss(layout));
    report.push(check_fsr(layout));
    report.push(check_sdl(layout));
    report.push(check_cache(layout));
    report.push(check_data(layout));
    report.push(check_separate(layout));

    report.push(check_pipeline(layout));
    report
}

fn check_exe_location(layout: &Layout) -> Check {
    let in_bin = layout
        .bin
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("bin"));
    if in_bin {
        Check::pass(
            "larp.exe location",
            format!(
                "{} (Larp root: {})",
                layout.exe.display(),
                layout.root.display()
            ),
        )
    } else {
        Check::fail(
            "larp.exe location",
            format!(
                "larp.exe is in {}, not in a bin\\ folder under the Larp root",
                layout.bin.display()
            ),
            "Copy larp.exe into Larp\\bin\\ beside shader-replace\\, dlss\\ and fsr\\.",
        )
    }
}

fn check_shader_replace(layout: &Layout) -> Check {
    use larp_gpu::shader_replace::Configured;
    let (dir, source) = match &layout.shader_replace {
        // The runtime reads an off value as "no replacements", not as the
        // default folder; say so instead of passing the packaged folder.
        Configured::Disabled => {
            return Check::warn(
                "shader-replace",
                "off (LARP_SHADER_REPLACE=0/off/none): the title loads no replacement shaders",
                "Unset LARP_SHADER_REPLACE, or name the packaged shader-replace folder, to load replacements.",
            );
        }
        Configured::Folder(dir) => (dir.clone(), "LARP_SHADER_REPLACE"),
        Configured::Default => (layout.bin.join("shader-replace"), "bin\\shader-replace"),
    };
    if !dir.is_dir() {
        return Check::fail(
            "shader-replace",
            format!("{source} is not a folder: {}", dir.display()),
            "Extract the FULL release so shader-replace\\ sits in Larp\\bin\\ (or point LARP_SHADER_REPLACE at it).",
        );
    }
    let (usable, refused) = count_dxil(&dir);
    let detail = format!(
        "{usable} usable .dxil replacement(s) in {}{}",
        dir.display(),
        if refused == 0 {
            String::new()
        } else {
            format!(" ({refused} empty or not a DXBC container)")
        }
    );
    if usable == 0 {
        return Check::fail(
            "shader-replace",
            detail,
            "Extract the FULL release's shader-replace\\ tree; a source build needs its target\\shader-replace\\ folder.",
        );
    }
    if refused > 0 {
        Check::warn(
            "shader-replace",
            detail,
            "Remove the invalid .dxil files or re-extract shader-replace\\ from the FULL release.",
        )
    } else {
        Check::pass("shader-replace", detail)
    }
}

fn count_dxil(dir: &Path) -> (usize, usize) {
    let mut usable = 0;
    let mut refused = 0;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file()
                || !path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("dxil"))
            {
                continue;
            }
            match fs::read(&path) {
                Ok(bytes) if bytes.starts_with(b"DXBC") => usable += 1,
                _ => refused += 1,
            }
        }
    }
    (usable, refused)
}

fn check_d3d12(layout: &Layout) -> Check {
    let path = layout.bin.join("D3D12").join("D3D12Core.dll");
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) => {
            return Check::fail(
                "D3D12Core.dll",
                format!("{}: {e}", path.display()),
                "Copy D3D12Core.dll (Agility SDK 1.620.2) into Larp\\bin\\D3D12\\ or re-extract the FULL release.",
            );
        }
    };
    match crate::agility::agility_version(&bytes) {
        Some(version) if (600..=699).contains(&version) => Check::pass(
            "D3D12Core.dll",
            format!("Agility SDK 1.{version} at {}", path.display()),
        ),
        Some(version) => Check::warn(
            "D3D12Core.dll",
            format!(
                "Agility SDK 1.{version} at {}; larp is built for 1.620 and byte-offset buffer views need 1.6xx",
                path.display()
            ),
            "Replace it with the Agility SDK 1.620.2 D3D12Core.dll from the FULL release.",
        ),
        None => Check::warn(
            "D3D12Core.dll",
            format!(
                "{} is not an Agility SDK runtime; larp will fall back to Windows' D3D12 (no byte-offset buffer views)",
                path.display()
            ),
            "Replace it with the Agility SDK 1.620.2 D3D12Core.dll from the FULL release.",
        ),
    }
}

fn check_dlss(layout: &Layout) -> Check {
    let (dir, source) = match &layout.dlss_env {
        Some(dir) => (dir.clone(), "LARP_DLSS_PATH"),
        None => (layout.bin.join("dlss"), "bin\\dlss"),
    };
    let file = dir.join("nvngx_dlss.dll");
    if file.is_file() {
        Check::pass("DLSS", format!("{source}: {}", file.display()))
    } else {
        Check::warn(
            "DLSS",
            format!("no nvngx_dlss.dll in {source} ({})", dir.display()),
            "Copy dlss\\ from the FULL release into Larp\\bin\\ (or set LARP_DLSS_PATH).",
        )
    }
}

fn check_fsr(layout: &Layout) -> Check {
    let (dir, source) = match &layout.fsr_env {
        Some(dir) => (dir.clone(), "LARP_FSR_PATH"),
        None => (layout.bin.join("fsr"), "bin\\fsr"),
    };
    if !dir.is_dir() {
        return Check::warn(
            "FSR",
            format!("{source} is not a folder: {}", dir.display()),
            "Copy fsr\\ from the FULL release into Larp\\bin\\ (or set LARP_FSR_PATH); FSR stays unavailable.",
        );
    }
    let has_dll = ["amd_fidelityfx_loader_dx12.dll", "amd_fidelityfx_dx12.dll"]
        .iter()
        .any(|name| dir.join(name).is_file());
    if has_dll {
        Check::pass("FSR", format!("{source}: {}", dir.display()))
    } else {
        Check::warn(
            "FSR",
            format!(
                "{source} has no amd_fidelityfx_*_dx12.dll: {}",
                dir.display()
            ),
            "Re-extract fsr\\ from the FULL release (or set LARP_FSR_PATH); FSR stays unavailable.",
        )
    }
}

fn check_sdl(layout: &Layout) -> Check {
    let (dir, source) = match &layout.sdl_env {
        Some(dir) => (dir.clone(), "LARP_SDL_PATH"),
        None => (layout.bin.clone(), "bin"),
    };
    let file = dir.join("SDL3.dll");
    if file.is_file() {
        Check::pass("SDL3.dll", format!("{source}: {}", file.display()))
    } else {
        Check::warn(
            "SDL3.dll",
            format!("not found at {source} ({})", file.display()),
            "Copy SDL3.dll into Larp\\bin\\ (or set LARP_SDL_PATH) for DualSense/DS4 pads, or keep using XInput.",
        )
    }
}

#[derive(Debug)]
enum Writable {
    /// The folder exists and a probe file could be written and removed.
    Yes,
    /// The folder does not exist yet, but its nearest existing parent is writable.
    NotYet,
    /// It exists but no probe file could be written, or no parent is writable.
    No(String),
}

fn probe_writable(path: &Path) -> Writable {
    if path.exists() {
        if !path.is_dir() {
            return Writable::No("it exists but is not a folder".to_owned());
        }
        return match probe_file(path) {
            Ok(()) => Writable::Yes,
            Err(e) => Writable::No(e.to_string()),
        };
    }
    let mut ancestor = path.parent();
    while let Some(parent) = ancestor {
        if parent.as_os_str().is_empty() {
            break;
        }
        if parent.exists() {
            return match probe_file(parent) {
                Ok(()) => Writable::NotYet,
                Err(e) => Writable::No(format!("parent {} is not writable: {e}", parent.display())),
            };
        }
        ancestor = parent.parent();
    }
    Writable::No("no existing parent folder to test".to_owned())
}

fn probe_file(dir: &Path) -> std::io::Result<()> {
    for _ in 0..16 {
        let name = format!(
            ".larp-doctor-{}-{}.tmp",
            std::process::id(),
            probe_next()
        );
        match probe_named(dir, &name) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "every probe name larp doctor tried is taken",
    ))
}

fn probe_next() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Removes the probe however the write ends, including a panic.
struct Probe(PathBuf);

impl Drop for Probe {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Writes one probe under `name` and removes it. `create_new` never opens an
/// existing file, so a stale name with our PID is reported, not truncated;
/// the file is removed before the write result is returned, and a failed
/// removal is reported rather than ignored.
fn probe_named(dir: &Path, name: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    let path = dir.join(name);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    let probe = Probe(path.clone());
    let written = file.write_all(b"larp doctor");
    drop(file);
    let removed = fs::remove_file(&path);
    drop(probe);
    written?;
    removed
}

fn check_cache(layout: &Layout) -> Check {
    check_data_folder(
        "cache directory",
        &layout.cache_dir,
        layout.cache_from_env,
        "LARP_CACHE_DIR",
        "%LOCALAPPDATA%\\larp\\cache",
    )
}

fn check_data(layout: &Layout) -> Check {
    check_data_folder(
        "data directory",
        &layout.data_dir,
        layout.data_from_env,
        "LARP_DATA_DIR",
        "%LOCALAPPDATA%\\larp\\data",
    )
}

fn check_data_folder(
    name: &'static str,
    dir: &Path,
    from_env: bool,
    env_name: &str,
    default_hint: &str,
) -> Check {
    let source = if from_env { env_name } else { "default" };
    let mut problems = Vec::new();
    let mut fixes = Vec::new();
    if let Err(e) = larp_core::ensure_outside_repo(dir) {
        problems.push(e.to_string());
        fixes.push(format!("Move {env_name} outside the larp source tree."));
    }
    let mut note = String::new();
    match probe_writable(dir) {
        Writable::Yes => {}
        Writable::NotYet => note = " (not created yet; its parent is writable)".to_owned(),
        Writable::No(e) => {
            problems.push(format!("not writable: {e}"));
            fixes.push(format!(
                "Point {env_name} at a writable folder such as {default_hint}."
            ));
        }
    }
    let detail = format!("{} ({source}){note}", dir.display());
    if problems.is_empty() {
        Check::pass(name, detail)
    } else {
        Check::fail(
            name,
            format!("{detail}: {}", problems.join("; ")),
            fixes.join(" "),
        )
    }
}

fn check_separate(layout: &Layout) -> Check {
    let cache = &layout.cache_dir;
    let data = &layout.data_dir;
    let (problem, fix) = if same_path(cache, data) {
        (
            Some("cache and data are the same folder; deleting the cache would delete saves"),
            "Set LARP_DATA_DIR to a different folder from LARP_CACHE_DIR.",
        )
    } else if below(cache, data) {
        (
            Some(
                "the data folder is inside the cache folder; deleting the cache would delete saves",
            ),
            "Set LARP_DATA_DIR to a folder outside LARP_CACHE_DIR.",
        )
    } else if below(data, cache) {
        (
            Some("the cache folder is inside the data folder; keep derived data apart from saves"),
            "Set LARP_CACHE_DIR to a folder outside LARP_DATA_DIR.",
        )
    } else {
        (None, "")
    };
    match problem {
        Some(problem) => Check::fail(
            "cache/data separation",
            format!(
                "cache {}; data {}: {problem}",
                cache.display(),
                data.display()
            ),
            fix,
        ),
        None => Check::pass(
            "cache/data separation",
            format!("{} and {} are separate", cache.display(), data.display()),
        ),
    }
}

fn check_pipeline(layout: &Layout) -> Check {
    let env = layout.pipeline_env.as_ref().map(|p| p.as_os_str());
    let setting = settings_files(layout).iter().find_map(|path| {
        let bytes = fs::read(path).ok()?;
        last_value(&ini_entries(&decode_text(&bytes)), "pipeline_cache_dir").map(str::to_owned)
    });
    // The default is a real folder too: a writable cache root says nothing
    // about an existing, writable `pipelines` subfolder.
    let (dir, source) = match larp_core::config::pipelines_override(env, setting.as_deref()) {
        Some((dir, larp_core::config::PipelinesFrom::Env)) => {
            (dir, "LARP_PIPELINE_CACHE_DIR".to_owned())
        }
        Some((dir, larp_core::config::PipelinesFrom::Settings)) => {
            (dir, "pipeline_cache_dir in settings.ini".to_owned())
        }
        None => (layout.cache_dir.join("pipelines"), "default".to_owned()),
    };
    if let Err(e) = larp_core::ensure_outside_repo(&dir) {
        return Check::fail(
            "pipeline cache",
            format!("{source}: {}: {e}", dir.display()),
            "Move the pipeline cache outside the larp source tree (or remove pipeline_cache_dir).",
        );
    }
    match probe_writable(&dir) {
        Writable::Yes => Check::pass("pipeline cache", format!("{source}: {}", dir.display())),
        Writable::NotYet => Check::warn(
            "pipeline cache",
            format!("{source}: {} does not exist yet", dir.display()),
            "Create the folder, or copy the old pipeline cache there before the first start.",
        ),
        Writable::No(e) => Check::fail(
            "pipeline cache",
            format!("{source}: {}: {e}", dir.display()),
            "Point it at a writable folder, or remove it to use <cache>\\pipelines.",
        ),
    }
}

/// The current title's `settings.ini`, if its title ID is known. Without a
/// game folder the ID is unknown, and another title's settings must not be
/// read as this one's.
fn settings_files(layout: &Layout) -> Vec<PathBuf> {
    let Some(id) = title_id(layout) else {
        return Vec::new();
    };
    let path = layout.data_dir.join(format!("{id:08X}")).join("settings.ini");
    if path.is_file() { vec![path] } else { Vec::new() }
}

fn title_id(layout: &Layout) -> Option<u32> {
    let text = fs::read_to_string(layout.game_dir.as_ref()?.join("MicrosoftGame.config")).ok()?;
    let title = larp_hle::runtime::Title::from_manifest(&text);
    (title.id != 0).then_some(title.id)
}

fn ini_entries(text: &str) -> Vec<(String, String)> {
    text.trim_start_matches('\u{FEFF}')
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with([';', '#', '[']) {
                return None;
            }
            let (key, value) = line.split_once('=')?;
            let value = value.split([';', '#']).next().unwrap_or("").trim();
            Some((key.trim().to_owned(), value.to_owned()))
        })
        .collect()
}

fn last_value<'a>(entries: &'a [(String, String)], key: &str) -> Option<&'a str> {
    entries
        .iter()
        .rev()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, value)| value.as_str())
}

fn same_path(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}

fn below(parent: &Path, child: &Path) -> bool {
    let parent = path_key(parent);
    let child = path_key(child);
    let prefix = if parent.ends_with('\\') {
        parent.clone()
    } else {
        format!("{parent}\\")
    };
    child == parent || child.starts_with(&prefix)
}

fn path_key(path: &Path) -> String {
    let resolved = fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy().replace('/', "\\");
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    text.trim_end_matches('\\').to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("larp-doctor-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("a scratch folder");
        dir
    }

    fn touch(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().expect("a parent")).expect("the parent folder");
        fs::write(path, bytes).expect("the file written");
    }
    fn layout(root: &Path, exe: &Path) -> Layout {
        Layout {
            exe: exe.to_path_buf(),
            bin: exe.parent().expect("bin").to_path_buf(),
            root: root.to_path_buf(),
            game_dir: None,
            cache_dir: root.join("cache"),
            data_dir: root.join("data"),
            cache_from_env: false,
            data_from_env: false,
            shader_replace: larp_gpu::shader_replace::Configured::Default,
            pipeline_env: None,
            dlss_env: None,
            fsr_env: None,
            sdl_env: None,
        }
    }

    fn find<'a>(report: &'a Report, name: &str) -> &'a Check {
        report
            .checks
            .iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("no {name} check in {report:?}"))
    }

    /// A file version `1.<sdk>.2.0` as `D3D12Core.dll`'s `VS_FIXEDFILEINFO` holds it.
    fn d3d12_core(version: u32) -> Vec<u8> {
        let mut bytes = vec![0u8; 32];
        bytes.extend_from_slice(&0xFEEF_04BD_u32.to_le_bytes());
        bytes.extend_from_slice(&0x0001_0000_u32.to_le_bytes());
        bytes.extend_from_slice(&((1u32 << 16) | version).to_le_bytes());
        bytes.extend_from_slice(&0x0002_0000_u32.to_le_bytes());
        bytes
    }

    fn complete_runtime(root: &Path) -> Layout {
        let bin = root.join("bin");
        let exe = bin.join("larp.exe");
        touch(&exe, b"MZ");
        touch(
            &bin.join("shader-replace")
                .join("0123456789abcdef.compute.dxil"),
            b"DXBC fake",
        );
        touch(&bin.join("D3D12").join("D3D12Core.dll"), &d3d12_core(620));
        touch(&bin.join("dlss").join("nvngx_dlss.dll"), b"x");
        touch(&bin.join("fsr").join("amd_fidelityfx_dx12.dll"), b"x");
        touch(&bin.join("SDL3.dll"), b"x");
        fs::create_dir_all(root.join("cache")).expect("cache");
        fs::create_dir_all(root.join("cache").join("pipelines")).expect("pipelines");
        fs::create_dir_all(root.join("data").join("7952987A")).expect("data");
        // The title ID names the settings folder; doctor reads only this
        // title's settings.
        let game = root.join("game");
        touch(
            &game.join("MicrosoftGame.config"),
            b"<Game><TitleId>7952987A</TitleId></Game>",
        );

        touch(
            &root.join("data").join("7952987A").join("settings.ini"),
            b"[picture]\nresolution = 2560x1440\nupscaler = off\n[layer]\npipeline_cache_dir = default\n",
        );
        let mut layout = layout(root, &exe);
        layout.game_dir = Some(game);
        layout
    }

    #[test]
    fn a_complete_layout_passes_the_packaging_checks() {
        let root = scratch("complete");
        let layout = complete_runtime(&root);
        let report = inspect(&layout);
        for name in [
            "larp.exe location",
            "shader-replace",
            "D3D12Core.dll",
            "DLSS",
            "FSR",
            "SDL3.dll",
            "cache directory",
            "data directory",
            "cache/data separation",
            "pipeline cache",
        ] {
            assert_eq!(find(&report, name).level, Level::Pass, "{name}: {report:?}");
        }
        assert!(!report.failed(), "{report:?}");
        assert_eq!(report.exit_code(), 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_packaging_files_fail_with_a_fix() {
        let root = scratch("missing");
        let exe = root.join("bin").join("larp.exe");
        touch(&exe, b"MZ");
        fs::create_dir_all(root.join("cache")).expect("cache");
        fs::create_dir_all(root.join("data")).expect("data");
        let layout = layout(&root, &exe);
        let report = inspect(&layout);
        for name in ["shader-replace", "D3D12Core.dll"] {
            let check = find(&report, name);
            assert_eq!(check.level, Level::Fail, "{name}: {report:?}");
            assert!(check.fix.is_some(), "{name} has a fix");
        }
        assert_eq!(report.exit_code(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_pipeline_folder_inside_the_source_tree_is_refused() {
        let root = scratch("pipeline");
        let mut layout = complete_runtime(&root);
        let source = root.join("source");
        fs::create_dir_all(&source).expect("source");
        touch(&source.join(".larp-root"), b"");
        let pipes = source.join("pipelines");
        fs::create_dir_all(&pipes).expect("pipelines");
        // The setting is read from the title's settings.ini, as larp does.
        let settings = root.join("data").join("7952987A").join("settings.ini");
        touch(
            &settings,
            format!("[layer]\npipeline_cache_dir = {}\n", pipes.display()).as_bytes(),
        );
        let report = inspect(&layout);
        let check = find(&report, "pipeline cache");
        assert_eq!(check.level, Level::Fail, "{check:?}");
        assert!(check.detail.contains("source tree"), "{}", check.detail);

        let env_pipes = source.join("env-pipelines");
        fs::create_dir_all(&env_pipes).expect("env pipelines");
        layout.pipeline_env = Some(env_pipes);
        let report = inspect(&layout);
        assert_eq!(find(&report, "pipeline cache").level, Level::Fail);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cache_and_data_that_overlap_fail() {
        let root = scratch("overlap");
        let exe = root.join("bin").join("larp.exe");
        touch(&exe, b"MZ");
        let mut layout = layout(&root, &exe);
        layout.data_dir = layout.cache_dir.clone();
        fs::create_dir_all(&layout.cache_dir).expect("cache");
        let report = inspect(&layout);
        let check = find(&report, "cache/data separation");
        assert_eq!(check.level, Level::Fail, "{check:?}");
        assert!(check.detail.contains("same folder"), "{}", check.detail);

        layout.cache_dir = root.join("cache");
        layout.data_dir = root.join("cache").join("data");
        fs::create_dir_all(&layout.cache_dir).expect("cache");
        fs::create_dir_all(&layout.data_dir).expect("data");
        let report = inspect(&layout);
        let check = find(&report, "cache/data separation");
        assert_eq!(check.level, Level::Fail, "{check:?}");
        assert!(
            check.detail.contains("inside the cache"),
            "{}",
            check.detail
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn json_is_one_line_and_escapes_quotes_and_backslashes() {
        let report = Report {
            checks: vec![Check::fail(
                "x",
                "a \"quote\" \\ path\nand a tab\t",
                "do \"it\"",
            )],
        };
        let json = report.json();
        assert!(!json.contains('\n'), "{json}");
        assert!(json.contains("\"ok\":false"), "{json}");
        assert!(json.contains("\\\"quote\\\""), "{json}");
        assert!(json.contains("\\\\ path"), "{json}");
        assert!(json.contains("\\n"), "{json}");
        assert!(json.contains("\"fix\":\"do \\\"it\\\"\""), "{json}");
    }

    #[test]
    fn shareable_output_masks_the_profile_in_both_forms() {
        // `larp doctor` output is meant to be pasted into public issues, so
        // detail and fix text get the same masking `zip-logs` applies.
        let report = Report {
            checks: vec![
                Check::fail(
                    "cache",
                    r"cache is D:\Users\Example Name\game\cache and cannot be written",
                    r"allow writes to D:\Users\Example Name\game\cache",
                ),
                Check::warn(
                    "logs",
                    r"logs live in Z:\home\host-user\game\logs",
                    r"create Z:\home\host-user\game\logs",
                ),
            ],
        };
        let json = report.json();
        assert!(!json.contains("Example Name"), "{json}");
        assert!(!json.contains("host-user"), "{json}");
        assert!(!json.contains(r"Users\Example"), "{json}");
        assert_eq!(json.matches("<user>").count(), 4, "{json}");
    }

    #[test]
    fn an_explicit_shader_replacement_off_is_reported_as_off() {
        let root = scratch("shader-off");
        let mut layout = complete_runtime(&root);
        layout.shader_replace = larp_gpu::shader_replace::Configured::Disabled;
        let report = inspect(&layout);
        let check = find(&report, "shader-replace");
        assert_eq!(check.level, Level::Warn, "{check:?}");
        assert!(check.detail.contains("off"), "{}", check.detail);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_default_pipelines_folder_is_probed_too() {
        let root = scratch("default-pipes");
        let layout = complete_runtime(&root);
        fs::remove_dir(root.join("cache").join("pipelines")).expect("pipelines removed");
        let report = inspect(&layout);
        let check = find(&report, "pipeline cache");
        assert_eq!(check.level, Level::Warn, "{check:?}");
        assert!(check.detail.contains("does not exist yet"), "{}", check.detail);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn another_titles_settings_are_not_read_without_a_title_id() {
        let root = scratch("no-title");
        let mut layout = complete_runtime(&root);
        layout.game_dir = None;
        let source = root.join("source");
        fs::create_dir_all(&source).expect("source");
        touch(&source.join(".larp-root"), b"");
        let other = root.join("data").join("DEADBEEF");
        fs::create_dir_all(&other).expect("other title");
        touch(
            &other.join("settings.ini"),
            format!(
                "[layer]\npipeline_cache_dir = {}\n",
                source.join("pipes").display()
            )
            .as_bytes(),
        );

        let report = inspect(&layout);
        let check = find(&report, "pipeline cache");
        assert_eq!(check.level, Level::Pass, "{check:?}");
        assert!(check.detail.contains("default"), "{}", check.detail);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_probe_name_that_is_taken_is_never_truncated() {
        let root = scratch("probe");
        let path = root.join(".larp-doctor-probe.tmp");
        fs::write(&path, b"keep").expect("the existing file");
        let error = probe_named(&root, ".larp-doctor-probe.tmp").expect_err("the name is taken");
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).expect("the file"), b"keep");
        assert_eq!(fs::read_dir(&root).expect("the folder").count(), 1);
    }

    #[test]
    fn the_probe_leaves_no_file_behind() {
        let root = scratch("probe-clean");
        probe_file(&root).expect("a probe");
        assert_eq!(fs::read_dir(&root).expect("the folder").count(), 0);
        let _ = fs::remove_dir_all(&root);
    }
}
