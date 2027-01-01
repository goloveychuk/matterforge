//! Builds on the server. They run on without the page that started them, one after the other: each needs hundreds of MB.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use anyhow::{anyhow, ensure, Context, Result};
use mf_build::{Build, Report, Request};
use mf_js::{ModuleResolver, SdkSource};
use serde::Serialize;

use crate::projects::Projects;
use crate::sdks::Sdks;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum StepId {
    Runtime,
    Bytecode,
    Logic,
    Sdk,
    Link,
    Image,
    /// Only for an update.
    Send,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum StepStatus {
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct Step {
    step: StepId,
    status: StepStatus,
    detail: String,
    ms: u64,
    /// 0 to 1, for a download.
    #[serde(skip_serializing_if = "Option::is_none")]
    progress: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct File {
    name: String,
    bytes: u64,
    /// Where it goes in the flash, if it does.
    #[serde(skip_serializing_if = "Option::is_none")]
    offset: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: u64,
    pub target: String,
    pub finished: bool,
    pub error: Option<String>,
    steps: Vec<Step>,
    warnings: Vec<String>,
    report: Option<Report>,
    files: Vec<File>,
    total_ms: u64,
}

#[derive(Default)]
struct Entry {
    job: Job,
    /// For the factory data of the boards that are flashed with it.
    build: Option<Arc<Build>>,
}

pub struct Builds {
    sdks: Sdks,
    ld: Option<PathBuf>,
    dir: PathBuf,
    /// The last one of each project.
    jobs: Mutex<HashMap<String, Entry>>,
    running: Mutex<()>,
}

impl Builds {
    pub fn new(sdks: Sdks, ld: Option<PathBuf>, cache: &Path) -> Self {
        Self {
            sdks,
            ld,
            dir: cache.join("builds"),
            jobs: Mutex::default(),
            running: Mutex::default(),
        }
    }

    fn jobs(&self) -> MutexGuard<'_, HashMap<String, Entry>> {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn last(&self, project: &str) -> Option<Job> {
        self.jobs().get(project).map(|entry| entry.job.clone())
    }

    /// Notes a new build. [`Self::run`] does it.
    pub fn start(&self, project: &str) -> Result<u64> {
        let mut jobs = self.jobs();
        let entry = jobs.entry(project.to_string()).or_default();
        ensure!(
            entry.job.id == 0 || entry.job.finished,
            "\"{project}\" is being built already"
        );
        let id = entry.job.id + 1;
        *entry = Entry {
            job: Job {
                id,
                ..Job::default()
            },
            build: None,
        };
        Ok(id)
    }

    /// Builds the files of a project. `send` gets the update to pass on to a device, if it is for one.
    pub fn run(
        &self,
        projects: &Projects,
        project: &str,
        debug: bool,
        send: Option<&dyn Fn(Vec<u8>) -> Result<()>>,
    ) {
        let _one = self.running.lock().unwrap_or_else(|e| e.into_inner());
        let start = Instant::now();
        let steps = Steps {
            builds: self,
            project,
        };
        // A build that never finishes would block the project
        let build = || self.build(projects, project, debug, send, &steps);
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(build))
            .unwrap_or_else(|_| Err(anyhow!("the build crashed, see the log of the server")));
        self.update(project, |job| {
            job.total_ms = start.elapsed().as_millis() as u64;
            job.error = done.err().map(|e| format!("{e:#}"));
            job.finished = true;
        });
    }

    fn update(&self, project: &str, change: impl FnOnce(&mut Job)) {
        if let Some(entry) = self.jobs().get_mut(project) {
            change(&mut entry.job);
        }
    }

    fn build(
        &self,
        projects: &Projects,
        project: &str,
        debug: bool,
        send: Option<&dyn Fn(Vec<u8>) -> Result<()>>,
        steps: &Steps<'_>,
    ) -> Result<()> {
        let inputs = projects.build_inputs(project)?;
        let out = self.dir.join(project);
        std::fs::create_dir_all(&out).with_context(|| out.display().to_string())?;

        let (ir, es5) = steps.run(StepId::Runtime, |_| {
            let device = mf_js::evaluate_device(&inputs.device, SdkSource::Auto)?;
            self.update(project, |job| job.warnings = device.warnings);
            let dir = inputs.device.parent().unwrap_or(Path::new("."));
            let modules = ModuleResolver::new(dir, SdkSource::Auto);
            let es5 = mf_build::runtime(&device.ir, &modules)?;
            let detail = format!("{} B of ES5", es5.len());
            Ok(((device.ir, es5), detail))
        })?;
        let bytecode = steps.run(StepId::Bytecode, |_| {
            mf_js::smoke_test_runtime(&es5)?;
            let bytecode = mf_js::compile_es5_to_bytecode32(&es5, "runtime.es5.js")?;
            let detail = format!("{} B for the 32-bit VM", bytecode.bytes.len());
            Ok((bytecode, detail))
        })?;
        let radio = match ir.radio.as_str() {
            "thread" if inputs.battery => "thread-mtd",
            radio => radio,
        };
        let flavour = if debug { "-debug" } else { "" };
        let target = format!("{}-{radio}{flavour}", mf_build::chip_for_board(&ir.board)?);
        self.update(project, |job| job.target.clone_from(&target));
        let build = steps.run(StepId::Logic, |_| {
            let request = Request {
                ir,
                key: inputs.key,
                sequence: inputs.sequence,
                product_id: None,
                passcode: inputs.passcode,
                discriminator: inputs.discriminator,
            };
            let build = Build::new(request, bytecode.bytes, bytecode.version)?;
            let detail = format!("{} B, sequence {}", build.logic.len(), inputs.sequence);
            Ok((build, detail))
        })?;
        let sdk_dir = steps.run(StepId::Sdk, |progress| {
            let dir = self.sdks.get(&target, progress)?;
            Ok((dir, target.clone()))
        })?;
        // Linked::firmware is made in the same call, and takes a fraction of it
        let linked = steps.run(StepId::Link, |_| {
            let linked = mf_build::link(&build, &sdk_dir, self.ld.as_deref(), &out)?;
            let report = &linked.firmware.report;
            let (clusters, ms) = (report.clusters.len(), linked.linking.as_millis());
            let detail = format!("{} B, {clusters} clusters, ld {ms} ms", report.elf_bytes);
            Ok((linked, detail))
        })?;
        let firmware = linked.firmware;
        steps.run(StepId::Image, |_| {
            let mut files = vec![
                ("firmware.bin", firmware.image.as_slice()),
                ("logic.lbc", &build.logic),
                ("fctry.bin", &build.fctry),
                ("update.ota", &firmware.matter_ota),
            ];
            let mut of_sdk = Vec::new();
            for name in linked
                .sdk
                .flash
                .files
                .keys()
                .filter(|n| *n != "firmware.bin")
            {
                let path = sdk_dir.join(name);
                let data = std::fs::read(&path).with_context(|| path.display().to_string())?;
                of_sdk.push((name.as_str(), data));
            }
            files.extend(of_sdk.iter().map(|(name, data)| (*name, data.as_slice())));
            for (name, data) in &files {
                std::fs::write(out.join(name), data).with_context(|| format!("writing {name}"))?;
            }
            let flash = &linked.sdk.flash;
            let offset = |name: &str| match name {
                "firmware.bin" => Some(flash.app_offset),
                "logic.lbc" => Some(mf_linker::LOGIC_A_OFFSET),
                "fctry.bin" => Some(mf_linker::FCTRY_OFFSET),
                "bootloader.bin" => Some(flash.bootloader_offset),
                "partition-table.bin" => Some(flash.partition_table_offset),
                "ota_data_initial.bin" => flash.ota_data_offset,
                _ => None,
            };
            let mut list: Vec<File> = files
                .iter()
                .map(|(name, data)| File {
                    name: name.to_string(),
                    bytes: data.len() as u64,
                    offset: offset(name),
                })
                .collect();
            list.push(File {
                name: "firmware.elf".into(),
                bytes: firmware.report.elf_bytes as u64,
                offset: None,
            });
            let free = firmware.report.ota_slot_bytes - firmware.report.firmware_bytes;
            let detail = format!("{} B, {free} B free", firmware.report.firmware_bytes);
            if let Some(entry) = self.jobs().get_mut(project) {
                entry.job.files = list;
                entry.job.report = Some(firmware.report);
                entry.build = Some(Arc::new(build));
            }
            Ok(((), detail))
        })?;
        if let Some(send) = send {
            steps.run(StepId::Send, |_| {
                send(firmware.update)?;
                Ok(((), "the device was told".into()))
            })?;
        }
        Ok(())
    }

    /// A file of the last build. `None`: there is a newer one, or no such file.
    pub fn file(&self, project: &str, id: u64, name: &str) -> Option<Result<Vec<u8>>> {
        let job = self.last(project).filter(|job| job.id == id)?;
        job.files.iter().find(|file| file.name == name)?;
        let path = self.dir.join(project).join(name);
        Some(std::fs::read(&path).with_context(|| path.display().to_string()))
    }

    /// The last build, if it is still that one.
    pub fn built(&self, project: &str, id: u64) -> Result<Arc<Build>> {
        let jobs = self.jobs();
        let entry = jobs.get(project).filter(|entry| entry.job.id == id);
        entry
            .and_then(|entry| entry.build.clone())
            .with_context(|| format!("that build of \"{project}\" is gone: build it again"))
    }
}

struct Steps<'a> {
    builds: &'a Builds,
    project: &'a str,
}

impl Steps<'_> {
    /// `work` returns its result, and what to show of it.
    fn run<T>(
        &self,
        step: StepId,
        work: impl FnOnce(&dyn Fn(u64, u64)) -> Result<(T, String)>,
    ) -> Result<T> {
        let start = Instant::now();
        let show = |status, detail: String, progress| {
            let now = Step {
                step,
                status,
                detail,
                ms: start.elapsed().as_millis() as u64,
                progress,
            };
            self.builds.update(self.project, |job| {
                match job.steps.iter_mut().find(|s| s.step == step) {
                    Some(shown) => *shown = now,
                    None => job.steps.push(now),
                }
            });
        };
        show(StepStatus::Running, String::new(), None);
        let progress = |done: u64, all: u64| {
            let mb = |n: u64| n as f64 / 1e6;
            let detail = format!("{:.1} of {:.1} MB", mb(done), mb(all));
            let share = done as f64 / all.max(1) as f64;
            show(StepStatus::Running, detail, Some(share));
        };
        match work(&progress) {
            Ok((value, detail)) => {
                show(StepStatus::Done, detail, None);
                Ok(value)
            }
            Err(e) => {
                show(StepStatus::Failed, format!("{e:#}"), None);
                Err(e)
            }
        }
    }
}
