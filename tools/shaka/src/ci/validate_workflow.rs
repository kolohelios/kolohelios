//! Opt-in standalone validation through the same repo-wide preflight used locally.
//! The declaring project's devshell supplies shaka; no tools/shaka checkout,
//! publishing configuration, application secrets, or path filters are needed.

use std::collections::BTreeMap;
use std::path::Path;

use indexmap::IndexMap;
use serde::Deserialize;
use serde_yaml_ng::Value;

use super::workflow::{
    ActionStep, CancelInProgress, Concurrency, Empty, InlineJob, Job, Needs, On, PermissionLevel,
    Permissions, PullRequestTrigger, PushTrigger, RunStep, Step, Workflow,
};

/// A single conservative Nix devShell attribute, never an attribute path.
#[derive(Debug)]
pub struct ShellName(String);

impl<'de> Deserialize<'de> for ShellName {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        let mut bytes = name.bytes();
        if !bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
            || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(serde::de::Error::custom(
                "validation shell must match [A-Za-z][A-Za-z0-9_-]*",
            ));
        }
        Ok(Self(name))
    }
}

fn present_shell<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ShellName>, D::Error> {
    ShellName::deserialize(deserializer).map(Some)
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CiValidate {
    #[serde(default, deserialize_with = "present_shell")]
    shell: Option<ShellName>,
}

impl CiValidate {
    pub fn installable(&self, path: &str) -> String {
        match &self.shell {
            Some(shell) => format!("{path}#{}", shell.0),
            None => path.to_string(),
        }
    }

    /// Read only this project's selection; errors must not fall back to default.
    pub fn read(project_dir: &Path) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Project {
            #[serde(default)]
            ci: Ci,
        }
        #[derive(Default, Deserialize)]
        struct Ci {
            #[serde(default)]
            validate: CiValidate,
        }
        let output = crate::project::schema_check::cue_project(
            &["export"],
            &project_dir.join("project.cue"),
        )
        .map_err(|e| format!("failed to spawn cue: {e}"))?;
        if !output.status.success() {
            return Err(format!(
                "cue export failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        serde_json::from_slice::<Project>(&output.stdout)
            .map(|p| p.ci.validate)
            .map_err(|e| format!("invalid validation configuration: {e}"))
    }
}

pub fn build(name: &str, project_dir: &Path, config: &CiValidate) -> Workflow {
    // Quote paths even though canonical slot/name paths normally need no quoting.
    let path = config
        .installable(&project_dir.to_string_lossy())
        .replace('\'', "'\\''");
    let develop = format!("nix develop './{path}' --command");
    let action = |uses: &str, with: BTreeMap<String, Value>| {
        Step::Action(ActionStep {
            uses: uses.to_string(),
            id: None,
            name: None,
            if_: None,
            with,
            env: BTreeMap::new(),
        })
    };
    let run = |name: &str, command: String, if_: Option<String>| {
        Step::Run(RunStep {
            id: None,
            name: Some(name.to_string()),
            if_,
            run: command,
            env: BTreeMap::new(),
        })
    };
    let job = InlineJob {
        name: Some(format!("{name} validate")),
        needs: Needs::Multiple(vec![]),
        if_: None,
        runs_on: "ubuntu-latest".to_string(),
        permissions: None,
        env: BTreeMap::new(),
        outputs: BTreeMap::new(),
        steps: vec![
            action(
                "actions/checkout@v7",
                BTreeMap::from([("fetch-depth".to_string(), Value::Number(0.into()))]),
            ),
            action(
                "DeterminateSystems/nix-installer-action@main",
                BTreeMap::from([
                    ("determinate".to_string(), Value::Bool(true)),
                    ("flakehub".to_string(), Value::Bool(true)),
                ]),
            ),
            action(
                "DeterminateSystems/flakehub-cache-action@v3",
                BTreeMap::new(),
            ),
            run(
                "Colocate jj on the git checkout",
                format!("{develop} jj git init --colocate"),
                None,
            ),
            run(
                "shaka commit lint",
                format!(
                    "{develop} shaka commit lint -r '${{{{ github.event.pull_request.base.sha }}}}..${{{{ github.event.pull_request.head.sha }}}}'"
                ),
                Some("github.event_name == 'pull_request'".to_string()),
            ),
            // Deliberately unscoped: policy/schema/workflow edits must be gated
            // even when no application files changed. Preflight owns all checks,
            // including generation drift and workflow accounting.
            run(
                "shaka preflight",
                format!("{develop} shaka preflight"),
                None,
            ),
        ],
    };
    Workflow {
        name: format!("{name} validate"),
        on: On {
            pull_request: Some(PullRequestTrigger::All(Empty)),
            push: Some(PushTrigger {
                branches: vec!["main".to_string()],
                paths: vec![],
            }),
            workflow_dispatch: Some(Empty),
        },
        permissions: Some(Permissions {
            id_token: Some(PermissionLevel::Write),
            contents: Some(PermissionLevel::Read),
            pull_requests: None,
        }),
        concurrency: Some(Concurrency {
            group: format!("{name}-validate-${{{{ github.ref }}}}"),
            cancel_in_progress: CancelInProgress::Expression(
                "${{ github.event_name == 'pull_request' }}".to_string(),
            ),
        }),
        jobs: IndexMap::from([("validate".to_string(), Job::Inline(job))]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation_shell_config_rejects_unsafe_names_and_unknown_fields() {
        let cases: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/ci-generate/validation-shells.json"
        ))
        .unwrap();
        for case in cases["valid"].as_array().unwrap() {
            assert!(
                serde_json::from_value::<CiValidate>(case.clone()).is_ok(),
                "{case}"
            );
        }
        for case in cases["invalid"].as_array().unwrap() {
            assert!(
                serde_json::from_value::<CiValidate>(case.clone()).is_err(),
                "{case}"
            );
        }
    }
}
