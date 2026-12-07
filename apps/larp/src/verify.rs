//! `larp verify`: is this game dump laid out like a supported build?
//!
//! The dump-layout half of the game-build contract: the folder,
//! `game_scarlett_master.exe`, `MicrosoftGame.config`, `pack\` and the
//! top-level `.rpf` archives. The executable build hash and the `data\ttdb`
//! tables are a follow-up. The runtime layout, configuration and toolchain
//! are `larp doctor`'s contract.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::Result;
use walkdir::WalkDir;

/// The title executable the layer reads.
pub const EXE_NAME: &str = "game_scarlett_master.exe";
/// The package's nested archive directory, beside `data`.
pub const PACK_DIR: &str = "pack";
/// The package manifest (Windows keeps its name's case).
pub const MANIFEST: &str = "MicrosoftGame.config";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Pass,
    Warn,
    Fail,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Warn => "WARN",
            Self::Fail => "FAIL",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Check {
    pub id: &'static str,
    pub status: Status,
    pub detail: String,
    pub fix: Option<String>,
}

impl Check {
    fn pass(id: &'static str, detail: impl Into<String>) -> Self {
        Self {
            id,
            status: Status::Pass,
            detail: detail.into(),
            fix: None,
        }
    }

    fn warn(id: &'static str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            id,
            status: Status::Warn,
            detail: detail.into(),
            fix: Some(fix.into()),
        }
    }

    fn fail(id: &'static str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            id,
            status: Status::Fail,
            detail: detail.into(),
            fix: Some(fix.into()),
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Summary {
    pub pass: usize,
    pub warn: usize,
    pub fail: usize,
}

#[derive(Debug, Clone)]
pub struct Report {
    pub game_dir: Option<PathBuf>,
    pub hash: Option<String>,
    pub build: Option<&'static str>,
    /// `Some(true/false)` once the executable was hashed and the build table
    /// was asked; `None` when the build was not checked (the layout-only
    /// pass), so "unknown" is not reported as "unsupported".
    pub supported: Option<bool>,
    pub checks: Vec<Check>,
    pub summary: Summary,
    pub exit_status: u8,
}

impl Report {
    fn finish(
        game_dir: Option<PathBuf>,
        hash: Option<String>,
        build: Option<&'static str>,
        checks: Vec<Check>,
        strict: bool,
    ) -> Self {
        let mut summary = Summary::default();
        for check in &checks {
            match check.status {
                Status::Pass => summary.pass += 1,
                Status::Warn => summary.warn += 1,
                Status::Fail => summary.fail += 1,
            }
        }
        let exit_status = u8::from(summary.fail > 0 || (strict && summary.warn > 0));
        // "Unknown" when no hash was taken, not "unsupported".
        let supported = hash.as_ref().map(|_| build.is_some());
        Self {
            game_dir,
            hash,
            build,
            supported,
            checks,
            summary,
            exit_status,
        }
    }

    /// The stable machine-readable form, one object per run.
    pub fn to_json(&self) -> String {
        let mut out = String::from("{\n");
        let path = self.game_dir.as_ref().map(|p| p.to_string_lossy());
        let path = path.as_deref();
        let _ = writeln!(out, "  \"game_dir\": {},", json_opt(path));
        let _ = writeln!(out, "  \"hash\": {},", json_opt(self.hash.as_deref()));
        let _ = writeln!(out, "  \"build\": {},", json_opt(self.build));
        let _ = writeln!(
            out,
            "  \"supported\": {},",
            json_opt_bool(self.supported)
        );
        out.push_str("  \"checks\": [\n");
        for (i, check) in self.checks.iter().enumerate() {
            let _ = write!(
                out,
                "    {{\"id\": {}, \"status\": {}, \"detail\": {}, \"fix\": {}}}",
                json_string(check.id),
                json_string(check.status.as_str()),
                json_string(&check.detail),
                json_opt(check.fix.as_deref())
            );
            out.push_str(if i + 1 == self.checks.len() { "\n" } else { ",\n" });
        }
        out.push_str("  ],\n");
        let _ = writeln!(
            out,
            "  \"summary\": {{\"pass\": {}, \"warn\": {}, \"fail\": {}}},",
            self.summary.pass, self.summary.warn, self.summary.fail
        );
        let _ = writeln!(out, "  \"exit_status\": {}", self.exit_status);
        out.push('}');
        out
    }

    fn print_human(&self) {
        for check in &self.checks {
            println!(
                "{:<15} {:<4}  {}",
                label(check.id),
                check.status.as_str(),
                check.detail
            );
            if let Some(fix) = &check.fix {
                println!("{:<15} {:<4}  fix: {fix}", "", "");
            }
        }
        println!();
        println!(
            "{:<15} {:<4}  {} pass, {} warn, {} fail",
            "result",
            if self.exit_status == 0 {
                "PASS"
            } else {
                "FAIL"
            },
            self.summary.pass,
            self.summary.warn,
            self.summary.fail
        );
    }
}

/// What the file system says about a dump. Gathering is separate from
/// judging so that the checks can be tested without a real title.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub game_dir: PathBuf,
    pub is_dir: bool,
    pub exe: Option<u64>,
    pub manifest: bool,
    pub rpfs: Vec<String>,
    pub pack_rpfs: Option<usize>,
}

/// Reads the game folder; never writes to it.
pub fn collect(game_dir: &Path) -> Facts {
    let mut facts = Facts {
        game_dir: game_dir.to_path_buf(),
        is_dir: game_dir.is_dir(),
        ..Facts::default()
    };
    if !facts.is_dir {
        return facts;
    }
    let exe = game_dir.join(EXE_NAME);
    facts.exe = file_len(&exe);
    let pack_dir = game_dir.join(PACK_DIR);
    facts.pack_rpfs = pack_dir.is_dir().then(|| count_files(&pack_dir, "rpf"));
    facts.manifest = game_dir.join(MANIFEST).is_file();
    if let Ok(entries) = std::fs::read_dir(game_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path
                    .extension()
                    .is_some_and(|ext| ext.to_string_lossy().eq_ignore_ascii_case("rpf"))
                && let Some(name) = path.file_name()
            {
                facts.rpfs.push(name.to_string_lossy().into_owned());
            }
        }
    }
    facts.rpfs.sort_by_key(|name| name.to_ascii_lowercase());
    facts
}

/// Judges the gathered facts. Warnings alone exit 0 unless `strict`.
pub fn evaluate(facts: &Facts, strict: bool) -> Report {
    if !facts.is_dir {
        let detail = format!(
            "{} does not exist or is not a folder",
            facts.game_dir.display()
        );
        return Report::finish(
            Some(facts.game_dir.clone()),
            None,
            None,
            vec![Check::fail(
                "game-dir",
                detail,
                "Point verify at the folder holding game_scarlett_master.exe (or set LARP_GAME_DIR).",
            )],
            strict,
        );
    }

    let mut checks = vec![Check::pass(
        "game-dir",
        facts.game_dir.display().to_string(),
    )];

    match facts.exe {
        Some(bytes) => checks.push(Check::pass(
            "executable",
            format!("{EXE_NAME} ({bytes} bytes)"),
        )),
        None => checks.push(Check::fail(
            "executable",
            format!("{EXE_NAME} is missing"),
            "Put game_scarlett_master.exe at the top of the game folder.",
        )),
    }

    if facts.manifest {
        checks.push(Check::pass("manifest", MANIFEST));
    } else {
        checks.push(Check::warn(
            "manifest",
            format!("{MANIFEST} is missing"),
            "Restore MicrosoftGame.config from the package; without it the title id and storage fall back to 0.",
        ));
    }

    if facts.rpfs.is_empty() {
        checks.push(Check::fail(
            "rpf-archives",
            "no top-level .rpf archives",
            "Keep game_scarlett_master.exe in the same folder as appdata0.rpf and the other .rpf archives.",
        ));
    } else {
        checks.push(Check::pass(
            "rpf-archives",
            format!("{} top-level .rpf archive(s)", facts.rpfs.len()),
        ));
    }

    match facts.pack_rpfs {
        Some(count) if count > 0 => checks.push(Check::pass(
            "pack",
            format!("{PACK_DIR} ({count} .rpf archives)"),
        )),
        Some(_) => checks.push(Check::warn(
            "pack",
            format!("{PACK_DIR} has no .rpf archives"),
            "Restore pack/ from a complete dump if story or world content fails to load.",
        )),
        None => checks.push(Check::warn(
            "pack",
            format!("{PACK_DIR} is missing"),
            "Restore pack/ from a complete dump if story or world content fails to load.",
        )),
    }

    Report::finish(Some(facts.game_dir.clone()), None, None, checks, strict)
}

/// Runs the command, prints the report and returns the exit status.
pub fn run(game_dir: Option<PathBuf>, json: bool, strict: bool) -> Result<u8> {
    let game_dir = match game_dir {
        Some(dir) => dir,
        None => match larp_core::Config::load()?.game_dir {
            Some(dir) => dir,
            None => {
                let report = Report::finish(
                    None,
                    None,
                    None,
                    vec![Check::fail(
                        "game-dir",
                        "no game folder was given and LARP_GAME_DIR is not set",
                        "Pass a folder (larp verify <game_dir>) or set LARP_GAME_DIR.",
                    )],
                    strict,
                );
                print_report(&report, json);
                return Ok(report.exit_status);
            }
        },
    };
    let facts = collect(&game_dir);
    let report = evaluate(&facts, strict);
    print_report(&report, json);
    Ok(report.exit_status)
}

fn print_report(report: &Report, json: bool) {
    if json {
        println!("{}", report.to_json());
    } else {
        report.print_human();
    }
}

fn file_len(path: &Path) -> Option<u64> {
    std::fs::metadata(path)
        .ok()
        .filter(|meta| meta.is_file())
        .map(|meta| meta.len())
}

/// Files with `extension` below `dir`, following directory links (a symlink
/// farm is a supported way to assemble a dump).
fn count_files(dir: &Path, extension: &str) -> usize {
    WalkDir::new(dir)
        .follow_links(true)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .filter(|entry| {
            entry
                .path()
                .extension()
                .is_some_and(|ext| ext.to_string_lossy().eq_ignore_ascii_case(extension))
        })
        .count()
}

fn label(id: &str) -> &str {
    match id {
        "game-dir" => "game folder",
        "rpf-archives" => "rpf archives",
        other => other,
    }
}

/// A JSON string or `null`.
fn json_opt(value: Option<&str>) -> String {
    value.map_or_else(|| "null".to_owned(), json_string)
}

/// `true`/`false`, or `null` when the build was not checked.
fn json_opt_bool(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => "true",
        Some(false) => "false",
        None => "null",
    }
}

/// A JSON string literal, escaped without pulling in a serialiser.
fn json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch < '\u{20}' => {
                let _ = write!(out, "\\u{:04x}", ch as u32);
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    /// A fresh folder under the system temporary folder.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("larp-verify-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("the scratch folder");
        dir
    }

    fn touch(path: &Path) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("the scratch parent");
        }
        std::fs::write(path, b"").expect("the scratch file");
    }

    /// Names are the completeness check's business, not the layout check's.
    const SAMPLE_RPFS: [&str; 3] = ["appdata0.rpf", "common.rpf", "levels.rpf"];

    /// A complete-looking dump layout, with a fake (small) executable.
    fn fake_dump(name: &str) -> PathBuf {
        let dir = scratch(name);
        std::fs::write(dir.join(EXE_NAME), b"not the real title").expect("the fake executable");
        touch(&dir.join(PACK_DIR).join("core_restofworld.rpf"));
        touch(&dir.join(MANIFEST));
        for name in SAMPLE_RPFS {
            touch(&dir.join(name));
        }
        dir
    }

    fn status(report: &Report, id: &str) -> Status {
        report
            .checks
            .iter()
            .find(|check| check.id == id)
            .unwrap_or_else(|| panic!("no {id} check in {report:?}"))
            .status
    }

    /// A dump changed by `change`, judged relaxed and under `--strict`.
    fn judged(name: &str, change: impl FnOnce(&Path)) -> (Report, Report, PathBuf) {
        let dir = fake_dump(name);
        change(&dir);
        let facts = collect(&dir);
        (evaluate(&facts, false), evaluate(&facts, true), dir)
    }

    #[test]
    fn a_complete_dump_passes() {
        let dir = fake_dump("complete");
        let report = evaluate(&collect(&dir), false);
        assert_eq!(report.exit_status, 0, "{report:?}");
        assert_eq!(report.checks.len(), 5, "{report:?}");
        assert_eq!(report.summary.warn, 0, "{report:?}");
        assert!(
            report
                .checks
                .iter()
                .all(|check| check.status == Status::Pass)
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_missing_executable_fails() {
        let (report, _, dir) = judged("no-exe", |dir| {
            std::fs::remove_file(dir.join(EXE_NAME)).expect("removing the executable");
        });
        assert_eq!(report.exit_status, 1, "{report:?}");
        assert_eq!(status(&report, "executable"), Status::Fail);
        assert_eq!(report.hash, None);
        assert_eq!(report.supported, None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn no_archives_at_all_fails() {
        let (report, _, dir) = judged("no-rpf", |dir| {
            for name in SAMPLE_RPFS {
                std::fs::remove_file(dir.join(name)).expect("removing an archive");
            }
        });
        assert_eq!(report.exit_status, 1, "{report:?}");
        assert_eq!(status(&report, "rpf-archives"), Status::Fail);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn warnings_alone_are_zero_unless_strict() {
        let cases: [(&str, fn(&Path), &str); 2] = [
            ("no-manifest", |dir| {
                std::fs::remove_file(dir.join(MANIFEST)).expect("removing the manifest");
            }, "manifest"),
            ("no-pack", |dir| {
                std::fs::remove_dir_all(dir.join(PACK_DIR)).expect("removing pack");
            }, "pack"),
        ];
        for (name, change, id) in cases {
            let (report, strict, dir) = judged(name, change);
            assert_eq!(report.exit_status, 0, "{report:?}");
            assert_eq!(report.summary.warn, 1, "{report:?}");
            assert_eq!(status(&report, id), Status::Warn, "{report:?}");
            assert_eq!(strict.exit_status, 1, "{strict:?}");
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// The JSON object and the exit status are one value: one warning is `0`
    /// normally and `1` with `--strict`, in both places. The process-level
    /// half is `tests/verify_cli.rs`.
    #[test]
    fn one_warning_is_zero_normally_and_one_under_strict_in_json_and_report() {
        let (report, strict, dir) = judged("json-parity", |dir| {
            std::fs::remove_file(dir.join(MANIFEST)).expect("removing the manifest");
        });
        assert_eq!((report.summary.warn, report.summary.fail), (1, 0), "{report:?}");
        for (report, expected) in [(report, 0_u8), (strict, 1_u8)] {
            assert_eq!(report.exit_status, expected, "{report:?}");
            let json = report.to_json();
            assert!(
                json.contains(&format!("\"exit_status\": {expected}")),
                "{json}"
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_missing_game_folder_is_a_single_failure() {
        let missing =
            std::env::temp_dir().join(format!("larp-verify-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&missing);
        let report = evaluate(&collect(&missing), false);
        assert_eq!(report.exit_status, 1, "{report:?}");
        assert_eq!(report.checks.len(), 1);
        assert_eq!(status(&report, "game-dir"), Status::Fail);
    }

    #[test]
    fn json_has_a_stable_shape_and_escapes_values() {
        let dir = fake_dump("json");
        let mut facts = collect(&dir);
        facts.game_dir = PathBuf::from("D:\\dump \"one\"\nline");
        let text = evaluate(&facts, true).to_json();
        assert!(
            text.starts_with("{\n  \"game_dir\": \"D:\\\\dump \\\"one\\\"\\nline\",\n"),
            "{text}"
        );
        assert!(text.contains("  \"hash\": null,\n"), "{text}");
        assert!(text.contains("  \"build\": null,\n"), "{text}");
        assert!(text.contains("  \"supported\": null,\n"), "{text}");
        assert!(
            text.contains("  \"checks\": [\n    {\"id\": \"game-dir\""),
            "{text}"
        );
        assert!(text.contains("\"fix\": null"), "{text}");
        assert!(text.contains("\"id\": \"pack\""), "{text}");
        assert!(
            text.contains("  \"summary\": {\"pass\": 5, \"warn\": 0, \"fail\": 0},\n"),
            "{text}"
        );
        assert!(text.contains("  \"exit_status\": 0\n}"), "{text}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn json_nulls_the_missing_build_and_escapes_without_a_serialiser() {
        assert_eq!(
            json_string("a\"b\\c\nd\te\u{08}\u{0c}\u{1}"),
            "\"a\\\"b\\\\c\\nd\\te\\b\\f\\u0001\""
        );
        let missing = std::env::temp_dir()
            .join(format!("larp-verify-json-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&missing);
        let text = evaluate(&collect(&missing), false).to_json();
        assert!(text.contains("\"hash\": null"), "{text}");
        assert!(text.contains("\"build\": null"), "{text}");
        assert!(text.contains("\"supported\": null"), "{text}");
        assert!(text.contains("\"exit_status\": 1"), "{text}");
    }
}
