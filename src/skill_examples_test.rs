use crate::{AutoWorkflowCommand, Cli, Commands, TaskCommand, TranscriptCommand, VideoCommand};
use clap::Parser;
use std::collections::BTreeSet;

// These are single-line examples. Keep PowerShell variables literal; never run the commands.
fn command_line(line: &str) -> Option<&str> {
    let line = line.trim();
    let invocation = if line.starts_with('$') {
        line.split_once('=')?.1.trim_start()
    } else {
        line
    };
    invocation
        .starts_with("siaocut ")
        .then(|| invocation.split('|').next().unwrap())
}

#[test]
fn skill_powershell_examples_follow_the_cli_and_cover_the_review_flow() {
    let mut powershell = false;
    let mut steps = BTreeSet::new();
    let mut profiles = BTreeSet::new();
    for (index, line) in include_str!("../skills/siaocut/SKILL.md")
        .lines()
        .enumerate()
    {
        if let Some(language) = line.trim().strip_prefix("```") {
            powershell = language.eq_ignore_ascii_case("powershell");
            continue;
        }
        if !powershell {
            continue;
        }
        let Some(command) = command_line(line) else {
            continue;
        };
        let mut quoted = false;
        let args = command
            .split(|c: char| {
                if c == '"' {
                    quoted = !quoted;
                }
                !quoted && c.is_whitespace()
            })
            .filter(|s| !s.is_empty())
            .map(|s| s.trim_matches('"'));
        let cli = Cli::try_parse_from(args)
            .unwrap_or_else(|err| panic!("SKILL.md line {}: {err}", index + 1));
        assert!(!quoted, "unclosed quote on line {}", index + 1);
        assert!(cli.json, "missing --json on line {}", index + 1);
        let step = match cli.command {
            Commands::Health => "health",
            Commands::Transcribe(_) => {
                assert!(
                    steps.contains("health"),
                    "check engines before transcription"
                );
                "transcribe"
            }
            Commands::Task(TaskCommand::Claim {
                task_id,
                payload_output,
                ..
            }) => {
                assert!(
                    task_id.is_some() && payload_output.is_some(),
                    "claim a specific task to a file"
                );
                "claim"
            }
            Commands::Task(TaskCommand::Heartbeat { .. }) => "heartbeat",
            Commands::Task(TaskCommand::Submit { .. }) => "submit",
            Commands::Task(TaskCommand::Diff { .. }) => "diff",
            Commands::Audit { .. } => "audit",
            Commands::Transcript(TranscriptCommand::Export(_))
            | Commands::Video(VideoCommand::Export { .. }) => {
                assert!(steps.contains("audit"), "audit before exporting");
                "export"
            }
            Commands::Auto(AutoWorkflowCommand::Start(args)) => {
                profiles.insert(args.profile);
                continue;
            }
            _ => continue,
        };
        steps.insert(step);
    }
    for step in [
        "transcribe",
        "claim",
        "heartbeat",
        "submit",
        "diff",
        "export",
    ] {
        assert!(steps.contains(step), "missing example for {step}");
    }
    for profile in ["draft", "balanced", "delivery"] {
        assert!(
            profiles.contains(profile),
            "missing workflow profile {profile}"
        );
    }
}
