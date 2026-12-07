//! Process-level parity for `larp verify --json --strict`.
//!
//! Set `LARP_TEST_GAME_DIR` to a supported dump to run these checks; without
//! it the test skips (no game files live in the repository). The fixture
//! hard-links the dump's executable and `.rpf` archives (no copies) and
//! leaves out `MicrosoftGame.config`, so it has exactly one warning. A hard
//! link cannot cross volumes, so when the system temporary folder is on
//! another volume the fixture is made beside the dump.

use std::path::{Path, PathBuf};
use std::process::Command;

const EXE: &str = "game_scarlett_master.exe";

#[test]
fn strict_json_exit_status_matches_the_process_exit_code() {
    let Some(dump) = supported_dump() else {
        return;
    };
    let Some(fixture) = fixture_with_one_warning(&dump) else {
        return;
    };
    let exe = env!("CARGO_BIN_EXE_larp");
    for (strict, expected) in [(false, 0), (true, 1)] {
        let run = run(exe, &fixture.dir, strict);
        assert_eq!(
            run.code,
            Some(expected),
            "strict={strict}\nstdout:\n{}\nstderr:\n{}",
            run.stdout,
            run.stderr
        );
        assert!(
            run.stdout
                .contains("\"summary\": {\"pass\": 4, \"warn\": 1, \"fail\": 0}"),
            "expected exactly the one manifest warning:\n{}",
            run.stdout
        );
        assert!(
            run.stdout
                .contains(&format!("\"exit_status\": {expected}")),
            "JSON exit_status should match the process exit:\n{}",
            run.stdout
        );
    }
}

struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run(exe: &str, game_dir: &Path, strict: bool) -> Run {
    let mut command = Command::new(exe);
    command.arg("verify").arg(game_dir).arg("--json");
    if strict {
        command.arg("--strict");
    }
    let output = command.output().expect("running larp verify");
    Run {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn supported_dump() -> Option<PathBuf> {
    let Some(dir) = std::env::var_os("LARP_TEST_GAME_DIR") else {
        eprintln!("skipping verify_cli: set LARP_TEST_GAME_DIR to a supported dump");
        return None;
    };
    let dir = std::path::absolute(PathBuf::from(dir)).ok()?;
    if !dir.join(EXE).is_file() {
        eprintln!("skipping verify_cli: {} has no {EXE}", dir.display());
        return None;
    }
    let report = run(env!("CARGO_BIN_EXE_larp"), &dir, false);
    if !report.stdout.contains("\"warn\": 0") || !report.stdout.contains("\"fail\": 0") {
        eprintln!(
            "skipping verify_cli: {} is not a complete dump:\n{}",
            dir.display(),
            report.stdout
        );
        return None;
    }
    Some(dir)
}

struct Fixture {
    dir: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fixture_with_one_warning(dump: &Path) -> Option<Fixture> {
    let base = scratch_base(dump)?;
    let dir = base.join(format!("larp-verify-cli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).ok()?;
    let fixture = Fixture { dir };

    link(&dump.join(EXE), &fixture.dir.join(EXE))?;
    // The layout check counts `pack/*.rpf`; one empty archive is enough.
    let pack = fixture.dir.join("pack");
    std::fs::create_dir_all(&pack).ok()?;
    std::fs::write(pack.join("core_restofworld.rpf"), b"").ok()?;

    for entry in std::fs::read_dir(dump).ok()?.flatten() {
        let path = entry.path();
        if path.is_file()
            && path
                .extension()
                .is_some_and(|ext| ext.to_string_lossy().eq_ignore_ascii_case("rpf"))
        {
            if let Some(name) = path.file_name() {
                link(&path, &fixture.dir.join(name))?;
            }
        }
    }
    // Deliberately no MicrosoftGame.config: the fixture's one warning.
    Some(fixture)
}

/// A folder the fixture can be hard-linked into: the temporary folder when
/// it is on the dump's volume, else beside the dump (removed afterwards).
fn scratch_base(dump: &Path) -> Option<PathBuf> {
    let temp = std::env::temp_dir();
    let root = |path: &Path| path.ancestors().last().map(Path::to_path_buf);
    if root(&temp) == root(dump) {
        return Some(temp);
    }
    let parent = dump.parent().filter(|parent| parent.is_dir())?;
    eprintln!(
        "verify_cli: system temporary folder is on another volume; fixture at {}",
        parent.display()
    );
    Some(parent.to_path_buf())
}

fn link(from: &Path, to: &Path) -> Option<()> {
    match std::fs::hard_link(from, to) {
        Ok(()) => Some(()),
        Err(error) => {
            eprintln!(
                "skipping verify_cli: cannot hard-link {}: {error}",
                from.display()
            );
            None
        }
    }
}
