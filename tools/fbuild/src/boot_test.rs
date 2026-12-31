//! QEMU boot test runner (`fbuild boot-test`).

use crate::board_manifest::BoardManifest;
use crate::payload::{AssembleArgs, PayloadChoice, PlanArgs};
use crate::plan_executor::Resolved;
use clap::ValueEnum;
use fstart_crypto::pcr;
use fstart_image_build::boot_test::{Asset, Bank, Binding, BootTest, Reset};
use fstart_image_build::run::RunRecipe;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// The boot tests of `board`: its default plan's run recipe's.
pub fn load(root: &Path, board: &BoardManifest) -> Result<Vec<BootTest>, String> {
    let resolved = Resolved::load(root, board, PlanArgs::default().selection(None))?;
    match &resolved.plan.run {
        Some(recipe) => {
            validate(recipe).map_err(|e| format!("{}: {e}", board.board))?;
            Ok(recipe.tests.clone())
        }
        None => Ok(Vec::new()),
    }
}

/// What the recipe's types cannot express.
fn validate(recipe: &RunRecipe) -> Result<(), String> {
    let mut names = std::collections::BTreeSet::new();
    for test in &recipe.tests {
        let name = &test.name;
        PayloadChoice::from_str(&test.payload, false)
            .map_err(|_| format!("boot test {name}: unknown payload {}", test.payload))?;
        if !names.insert(name) {
            return Err(format!("boot test {name}: duplicate name"));
        }
        if test.expect.is_empty() {
            return Err(format!("boot test {name}: expects nothing"));
        }
        if test.measured.is_some() && recipe.tpm.is_none() {
            return Err(format!("boot test {name}: the machine has no TPM device"));
        }
    }
    Ok(())
}

fn alg(bank: Bank) -> u16 {
    match bank {
        Bank::Sha1 => pcr::ALG_SHA1,
        Bank::Sha256 => pcr::ALG_SHA256,
        Bank::Sha384 => pcr::ALG_SHA384,
        Bank::Sha512 => pcr::ALG_SHA512,
    }
}

/// How the runner boots and judges.
pub struct Runner {
    /// The boot assets; tests that need one are skipped without them.
    pub assets: Option<PathBuf>,
    pub logs: PathBuf,
    pub boot_timeout: Duration,
    /// How long QEMU's output must be quiet after the last expected line.
    pub quiet: Duration,
}

impl Default for Runner {
    fn default() -> Self {
        Self {
            assets: None,
            logs: PathBuf::from("target/boot-tests"),
            boot_timeout: Duration::from_secs(120),
            quiet: Duration::from_secs(10),
        }
    }
}

/// One selected scenario's verdict and the logs this invocation produced.
pub struct TestResult {
    pub verdict: Verdict,
    pub logs: Vec<PathBuf>,
}

impl Runner {
    /// Run `board`'s `tests`, returning results in test order.
    pub fn run(
        &self,
        root: &Path,
        board: &BoardManifest,
        tests: &[&BootTest],
    ) -> Result<Vec<TestResult>, String> {
        fs::create_dir_all(&self.logs)
            .map_err(|e| format!("create {}: {e}", self.logs.display()))?;
        Ok(tests
            .iter()
            .map(|test| self.run_one(root, board, test))
            .collect())
    }

    fn run_one(&self, root: &Path, board: &BoardManifest, test: &BootTest) -> TestResult {
        let name = &test.name;
        let board_name = &board.board;
        let log = self.logs.join(format!("{board_name}-{name}.log"));
        // Do not report stale logs from a prior invocation when a scenario
        // skips, or fails before QEMU or swtpm starts.
        let logs: Vec<_> = ["log", "swtpm-setup.log", "swtpm.log", "tpm"]
            .into_iter()
            .map(|ext| log.with_extension(ext))
            .filter(|path| match fs::remove_file(path) {
                Ok(()) => true,
                Err(e) => e.kind() == io::ErrorKind::NotFound,
            })
            .collect();
        github(&format!("::group::{board_name} {name}"));
        let verdict = self.boot(root, board, test, &log);
        github("::endgroup::");
        match &verdict {
            Verdict::Pass => println!("PASS {board_name} {name}"),
            Verdict::Skip(why) => println!("SKIP {board_name} {name} ({why})"),
            Verdict::Fail(why) => {
                println!("FAIL {board_name} {name} ({why})");
                github(&format!("::error title={board_name} {name}::{why}"));
            }
        }
        TestResult {
            verdict,
            logs: logs.into_iter().filter(|path| path.is_file()).collect(),
        }
    }

    /// The boot asset `binding` names.
    fn asset(&self, binding: &Binding) -> Result<PathBuf, Verdict> {
        let Some(assets) = &self.assets else {
            return Err(Verdict::Skip("needs --assets".into()));
        };
        let path = assets.join(binding.asset().path());
        if path.is_file() {
            Ok(path)
        } else {
            Err(Verdict::Fail(format!("no boot asset {}", path.display())))
        }
    }

    fn boot(&self, root: &Path, board: &BoardManifest, test: &BootTest, log: &Path) -> Verdict {
        // What this boot writes to, by the log: the copies are as large as the
        // images. The log joins the others once the boot is over.
        let scratch = match tempfile::tempdir_in(&self.logs) {
            Ok(scratch) => scratch,
            Err(e) => return Verdict::Fail(format!("{}: {e}", self.logs.display())),
        };
        let test_flash = scratch.path().join("test.flash");
        let mut assemble = AssembleArgs::default();
        let mut supplied = BTreeMap::new();
        let mut disk = None;
        for binding in &test.bindings {
            let path = match self.asset(binding) {
                Ok(path) => path,
                Err(verdict) => return verdict,
            };
            match binding {
                Binding::Input(name, _) => {
                    supplied.insert(name.clone(), path);
                }
                Binding::PayloadFile(name, _) => {
                    assemble
                        .payload_files
                        .push((name.clone(), path.display().to_string()));
                }
                Binding::Disk(_) => disk = Some(path),
            }
        }

        let payload = PayloadChoice::from_str(&test.payload, false).ok();
        let mut selection = PlanArgs::default().selection(payload);
        for (name, value) in &test.options {
            selection.set_option(name, value.clone());
        }
        let resolved = match Resolved::load(root, board, selection) {
            Ok(resolved) => resolved,
            Err(e) => return Verdict::Fail(format!("build: {e}")),
        };
        let update = test.bindings.iter().find_map(|b| match b {
            Binding::Disk(Asset::CapsuleDisk(update)) => Some(*update),
            _ => None,
        });
        let build = if update.is_some() {
            build_update(board, &resolved, assemble, supplied)
                .map(|(built, path)| (built, Some(path)))
        } else {
            crate::board_tool::qemu_image(board, &resolved, true, supplied, &assemble)
                .map(|built| (built, None))
        };
        let (mut built, capsule) = match build {
            Ok(pair) => pair,
            Err(e) => return Verdict::Fail(format!("build: {e}")),
        };
        if update.is_some() || !test.resets.is_empty() {
            built.recipe.args.retain(|arg| arg != "-no-reboot");
        }
        let mut image = built.image;
        // QEMU's media are made next to the artifact they hold.
        for (index, path) in image.artifacts.values_mut().enumerate() {
            let dir = scratch.path().join(index.to_string());
            let copy = dir.join(path.file_name().unwrap_or_default());
            if let Err(e) = fs::create_dir(&dir).and_then(|()| fs::copy(&*path, &copy)) {
                return Verdict::Fail(format!("copy {}: {e}", path.display()));
            }
            *path = copy;
        }
        let uses_pflash = built
            .recipe
            .media
            .iter()
            .any(|m| matches!(m, fstart_image_build::run::RunMedia::Pflash { .. }));
        if (!test.damage.is_empty() || uses_pflash)
            && let Err(e) = prepare_test_flash(&resolved.plan, &mut image, test, &test_flash)
        {
            return Verdict::Fail(e);
        }
        // The guest may write its disk: boot a copy, so tests stay
        // independent and read-only assets (a Nix store path) work.
        let disk = match disk {
            Some(source) => {
                let copy = scratch.path().join("disk");
                let copied = fs::copy(&source, &copy)
                    .and_then(|_| fs::set_permissions(&copy, fs::Permissions::from_mode(0o644)));
                if let Err(e) = copied {
                    return Verdict::Fail(format!("copy {}: {e}", source.display()));
                }
                if let Some(cap) = &capsule {
                    // The disposable GPT asset has one ESP, starting at LBA 2048.
                    let result = Command::new("mcopy")
                        .arg("-i")
                        .arg(format!("{}@@1048576", copy.display()))
                        .arg(cap)
                        .arg("::/EFI/UpdateCapsule/UPDATE.CAP")
                        .status();
                    if !matches!(result, Ok(status) if status.success()) {
                        return Verdict::Fail(format!("stage capsule: {result:?}"));
                    }
                }
                Some(copy.display().to_string())
            }
            None => None,
        };
        let swtpm = match &test.measured {
            Some(measured) => match crate::swtpm::Swtpm::start(&measured.tpm, Some(log)) {
                Ok(swtpm) => Some(swtpm),
                Err(e) => return Verdict::Fail(format!("swtpm: {e}")),
            },
            None => None,
        };
        let socket = swtpm.as_ref().map(crate::swtpm::Swtpm::socket);
        let launch = crate::qemu::Launch {
            disk: disk.as_deref(),
            smp: test.smp.as_deref(),
            tpm: socket.as_deref(),
            ..Default::default()
        };
        let command = crate::qemu::command(&built.recipe, &image, &built.external, &launch);
        let output;
        let outcome = match command {
            Ok(command) => {
                let program = command.get_program().to_os_string();
                let deadline = test.timeout.map_or(self.boot_timeout, Duration::from_secs);
                let live = scratch.path().join("log");
                let outcome = supervise(
                    command,
                    &live,
                    deadline,
                    &test.resets,
                    Some((&test.expect, self.quiet)),
                )
                .map_err(|e| crate::qemu::launch_error(&program, &e));
                output = fs::read(&live).unwrap_or_default();
                let kept = fs::rename(&live, log);
                outcome.and_then(|outcome| {
                    kept.map_err(|e| format!("keep {}: {e}", log.display()))
                        .map(|()| outcome)
                })
            }
            Err(e) => return Verdict::Fail(e),
        };
        drop(swtpm);
        let confirmed = if let Some(update) = update {
            let flash = test_flash.with_extension("pflash");
            fs::read(&flash)
                .map_err(|e| format!("read {}: {e}", flash.display()))
                .and_then(|bytes| {
                    let before = fs::read(&test_flash).map_err(|e| e.to_string())?;
                    let capsule = capsule.as_ref().ok_or("an update without a capsule")?;
                    let capsule = fs::read(capsule).map_err(|e| e.to_string())?;
                    fstart_image_build::boot_test::check_update(
                        update,
                        &resolved.plan,
                        &capsule,
                        &before,
                        &bytes,
                    )
                })
        } else {
            Ok(())
        };
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(e) => return Verdict::Fail(format!("run: {e}")),
        };
        match judge(test, &outcome, &String::from_utf8_lossy(&output)) {
            Ok(report) => {
                if let Err(why) = confirmed {
                    return fail_with_log(&why, log);
                }
                if let Some(report) = report {
                    let _ = fs::write(log.with_extension("tpm"), report);
                }
                Verdict::Pass
            }
            Err(why) => fail_with_log(&why, log),
        }
    }
}

/// Sign both releases with the same fresh, disposable key. Only the guest
/// writes OsIndications. Pre-seeding it in pflash bypasses the reset path.
fn build_update(
    board: &BoardManifest,
    resolved: &Resolved,
    mut args: AssembleArgs,
    supplied: BTreeMap<String, PathBuf>,
) -> Result<(crate::board_tool::QemuImage, PathBuf), String> {
    let mut key = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;
    fstart_image_build::boot_test::write_update_key(&mut key)?;
    args.release.signing_key = Some(key.path().to_owned());
    args.release.fw_version = std::num::NonZeroU32::new(1);
    let installed = crate::board_tool::qemu_image(board, resolved, true, supplied.clone(), &args)?;

    // Exercise the field-release path against the exact ROM the guest boots.
    // External media belong to the guest, not to the update image.
    args.release.fw_version = std::num::NonZeroU32::new(2);
    args.release.deployed = Some(installed.image.image.clone());
    let mut inputs = supplied;
    inputs.retain(|name, _| !installed.external.contains_key(name));
    let settings = crate::payload::store_settings(&args.settings, &args.secure_boot)?;
    let mut candidate = resolved.assemble(
        &crate::build_board::workspace_root()?,
        board,
        &crate::plan_executor::AssembleRequest {
            release: true,
            supplied: &inputs,
            payload_files: &args.payload_files,
            signing_key: args.release.signing_key.as_deref(),
            mode: args.release.mode()?,
            settings: &settings,
        },
    )?;
    let capsule = candidate
        .artifacts
        .remove("cap")
        .ok_or("missing field capsule")?;
    Ok((installed, capsule))
}

/// Copy the flash image to `copy` for a pflash or slot-damage test so neither
/// QEMU writes nor injected corruptions ever mutate the cached build artifact.
fn prepare_test_flash(
    plan: &fstart_image_build::build_plan::BuildPlan,
    image: &mut crate::assemble::AssembledImage,
    test: &BootTest,
    copy: &Path,
) -> Result<(), String> {
    use fstart_image_build::build_plan::ImageOperation;
    let x86_flash = plan.images.iter().find_map(|step| match &step.operation {
        ImageOperation::X86Flash(op) => Some((step.name.as_str(), op.as_ref())),
        _ => None,
    });
    let Some((step_name, flash_op)) = x86_flash else {
        if !test.damage.is_empty() {
            return Err("boot test requests slot damage, but plan has no x86 flash step".into());
        }
        return Ok(());
    };
    let source = image
        .artifacts
        .get(step_name)
        .ok_or_else(|| format!("missing artifact for flash step {step_name}"))?;
    let mut bytes = fs::read(source).map_err(|e| format!("read {}: {e}", source.display()))?;
    if !test.damage.is_empty() {
        let layout = flash_op
            .prolog_body()
            .and_then(|cfg| cfg.slot_layout)
            .ok_or("boot test requests slot damage on a non-slot flash layout")?;
        for &(slot, kind) in &test.damage {
            fstart_image_build::x86_flash::apply_slot_damage(&mut bytes, layout, slot, kind)?;
        }
    }
    fs::write(copy, &bytes).map_err(|e| format!("write {}: {e}", copy.display()))?;
    image
        .artifacts
        .insert(step_name.to_string(), copy.to_owned());
    Ok(())
}

/// Whether `output` of a boot that ended in `outcome` passes `test`; the
/// TPM report of a measured boot.
fn judge(test: &BootTest, outcome: &Outcome, output: &str) -> Result<Option<String>, String> {
    let missing: Vec<_> = test
        .expect
        .iter()
        .filter(|line| !output.contains(line.as_str()))
        .collect();
    if !missing.is_empty() {
        return Err(format!("{outcome}; missing {missing:?}"));
    }
    match outcome {
        Outcome::Exited(status) if status.success() => {}
        Outcome::TimedOut | Outcome::Done => {}
        Outcome::Exited(_) | Outcome::NoReset(_) | Outcome::Dead => {
            return Err(outcome.to_string());
        }
    }
    let rejected: Vec<_> = test
        .reject
        .iter()
        .filter(|line| output.contains(line.as_str()))
        .collect();
    if !rejected.is_empty() {
        return Err(format!("printed {rejected:?}"));
    }
    let Some(measured) = &test.measured else {
        return Ok(None);
    };
    let banks: Vec<_> = measured.tpm.banks.iter().map(|bank| alg(*bank)).collect();
    crate::tpm_log::verify(output, &measured.events, Some(&banks))
        .map(Some)
        .map_err(|e| format!("TPM log: {e}"))
}

/// The QEMU runner's judgment; tests not selected are reported by the CLI.
#[derive(Debug)]
pub enum Verdict {
    Pass,
    Skip(String),
    Fail(String),
}

/// Fail, showing the end of `log`: CI keeps the logs only as an artifact.
fn fail_with_log(why: &str, log: &Path) -> Verdict {
    if let Ok(text) = fs::read(log) {
        let text = String::from_utf8_lossy(&text);
        let lines: Vec<_> = text.lines().collect();
        let mut stderr = io::stderr().lock();
        for line in &lines[lines.len().saturating_sub(40)..] {
            let _ = writeln!(stderr, "{line}");
        }
    }
    Verdict::Fail(format!("{why}; {}", log.display()))
}

fn github(line: &str) {
    if std::env::var_os("GITHUB_ACTIONS").is_some() {
        println!("{line}");
    }
}

#[derive(Debug)]
enum Outcome {
    Exited(ExitStatus),
    /// Stopped at the deadline.
    TimedOut,
    /// The run ended before the reset that waits for this line.
    NoReset(String),
    /// The boot after the last reset printed none of the expected lines.
    Dead,
    /// Stopped once every expected line was printed.
    Done,
}

impl std::fmt::Display for Outcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Exited(status) => write!(f, "{status}"),
            Self::TimedOut => f.write_str("timed out"),
            Self::NoReset(line) => write!(f, "no reset after {line:?}"),
            Self::Dead => f.write_str("nothing expected after the last reset"),
            Self::Done => f.write_str("stopped when done"),
        }
    }
}

const POLL: Duration = Duration::from_millis(100);

/// What the monitor echoes, and no firmware prints.
const RESET: &str = "system_reset";

/// Type the reset into QEMU's monitor, which shares the console: Ctrl-A C
/// switches between the two. The machine stands still from before the echo of
/// [`RESET`] until [`resume`], so that nothing of the old boot comes after it.
fn reset(mut console: impl Write, reset: &Reset) -> io::Result<()> {
    console.write_all(b"\x01cstop\n")?;
    if reset.lose_cmos {
        for index in 0x78..0x80 {
            write!(console, "o /b 0x70 {index:#x}\no /b 0x71 0\n")?;
        }
    }
    writeln!(console, "{RESET}")?;
    console.flush()
}

fn resume(mut console: impl Write) -> io::Result<()> {
    console.write_all(b"cont\n\x01c")?;
    console.flush()
}

/// Run `command` with its output in `log` and do the `resets`, until it exits,
/// `deadline` passes, or, given `(expect, quiet)`, every `expect` line is in
/// the log and it has not grown for `quiet`. One of them must come after the
/// last reset, however the run ends.
fn supervise(
    mut command: Command,
    log: &Path,
    deadline: Duration,
    resets: &[Reset],
    done: Option<(&[String], Duration)>,
) -> io::Result<Outcome> {
    let file = fs::File::create(log)?;
    let mut child = command
        .stdin(if resets.is_empty() {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stdout(file.try_clone()?)
        .stderr(file)
        .spawn()?;
    let start = Instant::now();
    let (mut size, mut grown) = (0, Instant::now());
    let mut resets = resets.iter().peekable();
    // Where the output of the boot since the last reset starts.
    let mut boot = 0;
    let mut resetting = false;
    let alive = |boot, text: &[u8]| {
        let boot = (boot > 0).then(|| String::from_utf8_lossy(&text[boot..]));
        boot.zip(done).is_none_or(|(boot, (expect, _))| {
            expect.iter().any(|line| boot.contains(line.as_str()))
        })
    };
    let outcome = loop {
        let exited = child.try_wait()?;
        if exited.is_some() || start.elapsed() >= deadline {
            let outcome = exited.map_or(Outcome::TimedOut, Outcome::Exited);
            break match resets.peek() {
                Some(reset) => Outcome::NoReset(reset.after.clone()),
                None if alive(boot, &fs::read(log)?) => outcome,
                None => Outcome::Dead,
            };
        }
        if let (Some(next), Some(console)) = (resets.peek(), child.stdin.as_mut()) {
            let text = fs::read(log)?;
            let since = String::from_utf8_lossy(&text[boot..]);
            if resetting && since.contains(RESET) {
                // The echo comes just before the reset itself.
                thread::sleep(POLL);
                resume(console)?;
                (resetting, boot) = (false, text.len());
                resets.next();
            } else if !resetting && since.contains(&next.after) {
                reset(console, next)?;
                (resetting, boot) = (true, text.len());
            }
            thread::sleep(POLL);
            continue;
        }
        if let Some((expect, quiet)) = done {
            let now = fs::metadata(log)?.len();
            if now != size {
                (size, grown) = (now, Instant::now());
            } else if grown.elapsed() >= quiet {
                let log = fs::read(log)?;
                let text = String::from_utf8_lossy(&log);
                if alive(boot, &log) && expect.iter().all(|line| text.contains(line.as_str())) {
                    break Outcome::Done;
                }
            }
        }
        thread::sleep(POLL);
    };
    child.kill()?;
    child.wait()?;
    Ok(outcome)
}

#[cfg(test)]
#[path = "boot_test_tests.rs"]
mod tests;
