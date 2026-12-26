// ============================================================
// fio
// ============================================================
use crate::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{fs, os::unix::fs::DirBuilderExt, path::PathBuf, process::Command};
#[derive(Serialize, Deserialize, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Job {
    pub directory: String,
    pub kind: String,
    pub size_bytes: u64,
    pub runtime_sec: u32,
    pub numjobs: u32,
    pub confirm_write: bool,
}
impl Default for Job {
    fn default() -> Self {
        Self {
            directory: String::new(),
            kind: String::new(),
            size_bytes: 1 << 30,
            runtime_sec: 30,
            numjobs: 1,
            confirm_write: false,
        }
    }
}
pub struct Plan {
    pub dir: PathBuf,
    pub rw: &'static str,
    pub bs: u64,
    pub estimate: u64,
}
impl Job {
    pub fn validate(&self) -> Result<Plan> {
        let rw = match self.kind.as_str() {
            "seq_read" => "read",
            "seq_write" => "write",
            "rand_read" => "randread",
            "rand_write" => "randwrite",
            _ => return Err("invalid kind".into()),
        };
        let bs = if rw.starts_with("rand") {
            4096
        } else {
            1 << 20
        };
        if !(bs..=16 << 30).contains(&self.size_bytes)
            || !(1..=120).contains(&self.runtime_sec)
            || !(1..=4).contains(&self.numjobs)
        {
            return Err("invalid limits".into());
        }
        let dir = fs::canonicalize(&self.directory)?;
        if !std::path::Path::new(&self.directory).is_absolute()
            || !dir.is_dir()
            || dir.starts_with("/dev")
            || dir.starts_with("/proc")
            || dir.starts_with("/sys")
        {
            return Err("invalid directory".into());
        }
        let estimate = if rw.ends_with("write") {
            if !self.confirm_write {
                return Err("confirmation required".into());
            }
            self.size_bytes * self.numjobs as u64
        } else {
            0
        };
        Ok(Plan {
            dir,
            rw,
            bs,
            estimate,
        })
    }

    // ============================================================
    // Isolated fio execution
    // ============================================================
    pub fn run(&self, p: &Plan) -> Result<(i64, f64)> {
        let fio = crate::smart::tool("fio").ok_or("fio missing")?;
        // Pin the target directory and isolate generated names from existing files.
        let parent = fs::File::open(&p.dir)?;
        use std::os::fd::AsRawFd;
        let target = PathBuf::from(format!("/proc/self/fd/{}", parent.as_raw_fd()));
        if target.canonicalize()? != p.dir {
            return Err("directory changed".into());
        }
        let tmp = target.join(format!(
            ".perennis-{}-{}",
            std::process::id(),
            crate::timeutil::now()
        ));
        fs::DirBuilder::new().mode(0o700).create(&tmp)?;
        // create rejects existing paths. Avoid platform-specific open flags by
        // pinning the opened directory and checking its owner, mode, device and
        // emptiness through that same fd before running fio.
        use std::os::unix::fs::MetadataExt;
        let work = fs::File::open(&tmp)?;
        let pinned = PathBuf::from(format!("/proc/self/fd/{}", work.as_raw_fd()));
        let meta = work.metadata()?;
        if !meta.is_dir()
            || meta.uid() != fs::metadata("/proc/self")?.uid()
            || meta.mode() & 0o077 != 0
            || meta.dev() != parent.metadata()?.dev()
            || fs::read_dir(&pinned)?.next().is_some()
        {
            return Err("unsafe test directory".into());
        }
        let output = Command::new(fio.canonicalize()?)
            .current_dir(&pinned)
            .args([
                "--name=perennis",
                "--directory=.",
                &format!("--rw={}", p.rw),
                &format!("--bs={}", p.bs),
                &format!("--size={}", self.size_bytes),
                &format!("--numjobs={}", self.numjobs),
                "--time_based",
                &format!("--runtime={}", self.runtime_sec),
                "--output-format=json",
                "--group_reporting",
            ])
            .output();
        for i in 0..self.numjobs {
            let file = pinned.join(format!("perennis.{i}.0"));
            if let Err(e) = fs::remove_file(file) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    return Err(e.into());
                }
            }
        }
        fs::remove_dir(tmp)?;
        let o = output?;
        if !o.status.success() {
            return Err("fio failed".into());
        }
        parse(&serde_json::from_slice(&o.stdout)?, p.estimate > 0)
    }
}
fn parse(j: &Value, write: bool) -> Result<(i64, f64)> {
    let job = &j["jobs"][0];
    if job["error"].as_i64().unwrap_or(0) != 0 {
        return Err("fio job failed".into());
    }
    let r = &job[if write { "write" } else { "read" }];
    Ok((
        r["bw_bytes"]
            .as_i64()
            .or_else(|| r["bw"].as_i64()?.checked_mul(1024))
            .ok_or("missing bandwidth")?,
        r["iops"].as_f64().ok_or("missing IOPS")?,
    ))
}

// ============================================================
// Unit tests
// ============================================================
#[test]
fn limits() {
    let mut j = Job {
        directory: "/tmp".into(),
        kind: "rand_write".into(),
        numjobs: 4,
        ..Default::default()
    };
    assert!(j.validate().is_err());
    j.confirm_write = true;
    assert_eq!(j.validate().unwrap().estimate, 4 << 30);
    j.numjobs = 5;
    assert!(j.validate().is_err());
    j.numjobs = 1;
    j.runtime_sec = 121;
    assert!(j.validate().is_err());
    j.runtime_sec = 30;
    j.size_bytes = (16 << 30) + 1;
    assert!(j.validate().is_err());
    j.size_bytes = 1 << 30;
    j.directory = "/dev".into();
    assert!(j.validate().is_err());
    assert_eq!(
        parse(
            &serde_json::json!({"jobs":[{"read":{"bw_bytes":50,"iops":2.5}}]}),
            false
        )
        .unwrap(),
        (50, 2.5)
    )
}

#[test]
fn reject_device_alias() {
    use std::os::unix::fs::symlink;
    let alias = std::env::temp_dir().join(format!("perennis-alias-{}", std::process::id()));
    symlink("/dev", &alias).unwrap();
    let job = Job {
        directory: alias.to_string_lossy().into(),
        kind: "seq_read".into(),
        ..Default::default()
    };
    assert!(job.validate().is_err());
    fs::remove_file(alias).unwrap();
}
