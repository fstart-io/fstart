//! One fresh femu process per boot. A saved image is only returned after
//! checking the requested flash policy against that boot's input.
use crate::{Result, distribution::Distribution};
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    ops::Range,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub struct Case<'a> {
    pub dist: &'a Distribution<'a>,
    pub work: PathBuf,
    pub log: File,
}

impl<'a> Case<'a> {
    pub fn new(dist: &'a Distribution, name: &str) -> Result<Self> {
        let work = dist.tmp.join(name);
        fs::create_dir(&work)?;
        let log = File::options()
            .create(true)
            .truncate(true)
            .write(true)
            .read(true)
            .open(dist.options.logs.join(format!("{name}.log")))?;
        Ok(Self { dist, work, log })
    }

    pub fn asset(&self, name: &str) -> Result<PathBuf> {
        let path = self.dist.options.assets.join(name);
        if !path.is_file() {
            return Err(format!("missing boot asset {}", path.display()).into());
        }
        Ok(path)
    }

    pub fn command(&self, program: &Path) -> Result<Command> {
        let mut cmd = Command::new(program);
        cmd.stdin(Stdio::null())
            .stdout(self.log.try_clone()?)
            .stderr(self.log.try_clone()?);
        Ok(cmd)
    }

    pub fn boot<'b>(&'b self, machine: &str, image: &'b Path, marker: &str) -> Result<Boot<'b>> {
        let mut boot = self.emulate(machine, image)?;
        boot.command.args(["--expect-serial", marker]);
        Ok(boot)
    }

    pub fn emulate<'b>(&'b self, machine: &str, image: &'b Path) -> Result<Boot<'b>> {
        let mut command = self.command(&self.dist.options.femu_dir.join("femu"))?;
        command.arg(image).args([
            "--machine",
            machine,
            "--no-trace",
            "--max-instructions",
            "1400000000",
        ]);
        Ok(Boot {
            case: self,
            image,
            command,
        })
    }
}

pub struct Boot<'a> {
    case: &'a Case<'a>,
    image: &'a Path,
    pub command: Command,
}

pub struct Evidence {
    pub flash: PathBuf,
    pub console: String,
}

impl Boot<'_> {
    pub fn run(self) -> Result<String> {
        self.run_for(Duration::from_secs(360))
    }

    pub fn run_for(mut self, limit: Duration) -> Result<String> {
        let mut log = &self.case.log;
        writeln!(log, "\n{:?}", self.command)?;
        let start = log.stream_position()?;
        let mut child = self.command.spawn()?;
        let deadline = Instant::now() + limit;
        loop {
            if let Some(status) = child.try_wait()? {
                if !status.success() {
                    return Err(format!("{:?}: {status}", self.command).into());
                }
                break;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                child.wait()?;
                return Err(format!("{:?}: timed out after {limit:?}", self.command).into());
            }
            thread::sleep(Duration::from_millis(100));
        }
        // Only this boot can satisfy its assertions, not a previous boot or
        // the command line (which itself contains the expected milestone).
        log.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::new();
        log.read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    pub fn save(mut self, name: &str, policy: FlashPolicy) -> Result<Evidence> {
        let flash = self.case.work.join(format!("{name}.saved"));
        self.command.arg("--save-flash").arg(&flash);
        let input = self.image;
        let console = self.run()?;
        policy.check(&fs::read(input)?, &fs::read(&flash)?)?;
        Ok(Evidence { flash, console })
    }
}

pub enum FlashPolicy {
    Unchanged,
    MayChange(Range<usize>),
    MustChange(Range<usize>),
}

impl FlashPolicy {
    fn check(&self, before: &[u8], after: &[u8]) -> Result {
        if before.len() != after.len() {
            return Err("saved flash length changed".into());
        }
        let range = match self {
            Self::Unchanged => 0..0,
            Self::MayChange(r) | Self::MustChange(r) => {
                if r.is_empty() || r.end > before.len() {
                    return Err(format!("invalid mutable flash range {r:#x?}").into());
                }
                r.clone()
            }
        };
        if before[..range.start] != after[..range.start]
            || before[range.end..] != after[range.end..]
        {
            return Err(format!("flash changed outside {range:#x?}").into());
        }
        if matches!(self, Self::MustChange(_)) && before == after {
            return Err(format!("no flash change in {range:#x?}").into());
        }
        Ok(())
    }
}

#[test]
fn a_store_update_cannot_touch_either_neighbor() {
    use FlashPolicy::*;
    let before = b"abc";
    let store = 1..2;
    assert!(MustChange(store.clone()).check(before, before).is_err());
    assert!(MayChange(store.clone()).check(before, before).is_ok());
    assert!(MustChange(store.clone()).check(before, b"aBc").is_ok());
    assert!(Unchanged.check(before, b"aBc").is_err());
    for after in [b"ABc".as_slice(), b"aBC", b"ab", b"abcd"] {
        assert!(MayChange(store.clone()).check(before, after).is_err());
    }
}

pub fn require(text: &str, expected: &[&str]) -> Result {
    for line in expected {
        if !text.contains(line) {
            return Err(format!("missing {line:?}").into());
        }
    }
    Ok(())
}
