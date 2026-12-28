//! Provenance for completed saved-stimulus runs, independent of trace selection.
use crate::rtl_stimuli::Target;
use design_core::{modules::ElaborationOrigins, testbench::CheckReport, Workspace};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct Version {
    pub revision: u64,
    pub testbench_version: u64,
}

impl From<&Workspace> for Version {
    fn from(workspace: &Workspace) -> Self {
        Self {
            revision: workspace.revision,
            testbench_version: workspace.testbench.version,
        }
    }
}

#[derive(Clone, Copy, Serialize)]
pub(crate) struct Counts {
    pub passed: usize,
    pub total: usize,
}

impl From<&CheckReport> for Counts {
    fn from(report: &CheckReport) -> Self {
        Self {
            passed: report.passed,
            total: report.total,
        }
    }
}

#[derive(Clone, Serialize)]
pub(crate) struct Summary {
    pub engine: &'static str,
    pub target: Option<Target>,
    pub cycles: usize,
    pub assertions: Counts,
    pub agreement: Option<Counts>,
}

impl Summary {
    pub(crate) fn rust(cycles: usize, report: &CheckReport) -> Self {
        Self {
            engine: "rust",
            target: None,
            cycles,
            assertions: report.into(),
            agreement: None,
        }
    }
}

#[derive(Clone, Serialize)]
struct Instance {
    definition: String,
    display_path: String,
    width: Option<u8>,
}

#[derive(Clone, Serialize)]
pub(crate) struct Evidence {
    #[serde(flatten)]
    version: Version,
    summary: Summary,
    instances: BTreeMap<String, Instance>,
}

impl Evidence {
    pub(crate) fn new(version: Version, summary: Summary, origins: &ElaborationOrigins) -> Self {
        let instances = origins
            .instances
            .iter()
            .map(|(path, instance)| {
                (
                    path.clone(),
                    Instance {
                        definition: instance.definition.clone(),
                        display_path: instance.display_path.clone(),
                        width: instance.width,
                    },
                )
            })
            .collect();
        Self {
            version,
            summary,
            instances,
        }
    }
}

#[derive(Default)]
pub(crate) struct Recent {
    records: Vec<Evidence>,
}

impl Recent {
    pub(crate) fn record(&mut self, evidence: Evidence) {
        // Keep one completed record per engine and scope for the current inputs.
        self.records.retain(|record| {
            record.version == evidence.version
                && (record.summary.engine != evidence.summary.engine
                    || record.summary.target != evidence.summary.target)
        });
        self.records.push(evidence);
    }

    pub(crate) fn instance(&self, version: Version, path: &str) -> Value {
        let records = self
            .records
            .iter()
            .rev()
            .filter_map(|record| {
                if record.version != version {
                    return None;
                }
                let instance = record.instances.get(path)?;
                Some(json!({ "instance": instance, "summary": record.summary }))
            })
            .collect::<Vec<_>>();
        json!({
            "revision": version.revision, "testbench_version": version.testbench_version,
            "path": path, "records": records
        })
    }
}
