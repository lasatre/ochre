//! Goals (T3's `/goal`, `parseGoalCommand` and `OrchestrationV2ProviderGoal`): the control
//! message that keeps an agent working across turns until a criterion is met, the goal's state
//! as the provider reports it, and when a goal command stops the work in progress.

use serde::{Deserialize, Serialize};

/// A `/goal` control message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GoalCommand {
    Show,
    Clear,
    Pause,
    Resume,
    Set(String),
}

/// Reads a `/goal` control message. A message with attachments is an ordinary prompt, which
/// the caller checks.
pub fn parse_goal_command(text: &str) -> Option<GoalCommand> {
    let trimmed = text.trim();
    let rest = trimmed.strip_prefix("/goal")?;
    // `/goalie` is not `/goal`: the command ends at whitespace or the end.
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let argument = rest.trim();
    Some(match argument.to_lowercase().as_str() {
        "" | "edit" => GoalCommand::Show,
        "clear" => GoalCommand::Clear,
        "pause" => GoalCommand::Pause,
        "resume" => GoalCommand::Resume,
        _ => GoalCommand::Set(argument.to_owned()),
    })
}

/// T3's `ProviderGoalStatus`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    #[default]
    Active,
    Paused,
    Blocked,
    UsageLimited,
    BudgetLimited,
    Complete,
}

/// A thread's goal as its provider last reported it (T3's `OrchestrationV2ProviderGoal`). Claude
/// Code counts checks; Codex counts tokens and time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderGoal {
    pub objective: String,
    pub status: GoalStatus,
    /// How many times the provider checked the goal and found it unmet.
    #[serde(default)]
    pub checks: u32,
    /// What the last unmet check said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_check: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_used: Option<u64>,
    /// The tokens the goal may use, when it has a limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_used_seconds: Option<u64>,
}

impl ProviderGoal {
    pub fn active(objective: impl Into<String>, checks: u32) -> Self {
        Self {
            objective: objective.into(),
            status: GoalStatus::Active,
            checks,
            last_check: None,
            tokens_used: None,
            token_budget: None,
            time_used_seconds: None,
        }
    }

    /// T3's `canResume`: a goal that is neither running nor done can be resumed.
    pub fn can_resume(&self) -> bool {
        !matches!(self.status, GoalStatus::Active | GoalStatus::Complete)
    }
}

/// T3's `goalCommandStopsActiveRun`: a goal command sent into active work stops that work when
/// it starts or replaces goal work, or ends a goal that is driving the run.
pub fn goal_command_stops_active_run(command: &GoalCommand, goal: Option<GoalStatus>) -> bool {
    match command {
        GoalCommand::Set(_) | GoalCommand::Resume => true,
        GoalCommand::Clear | GoalCommand::Pause => goal == Some(GoalStatus::Active),
        GoalCommand::Show => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goal_commands_parse_like_t3() {
        use GoalCommand::*;
        assert_eq!(parse_goal_command("/goal"), Some(Show));
        assert_eq!(parse_goal_command("  /goal  "), Some(Show));
        assert_eq!(parse_goal_command("/goal edit"), Some(Show));
        assert_eq!(parse_goal_command("/goal CLEAR"), Some(Clear));
        assert_eq!(parse_goal_command("/goal pause"), Some(Pause));
        assert_eq!(parse_goal_command("/goal Resume"), Some(Resume));
        assert_eq!(
            parse_goal_command("/goal all tests pass\nand lint is clean"),
            Some(Set("all tests pass\nand lint is clean".into()))
        );
        assert_eq!(
            parse_goal_command("/goal   clear the backlog "),
            Some(Set("clear the backlog".into()))
        );
        assert_eq!(parse_goal_command("/goalie"), None);
        assert_eq!(parse_goal_command("please /goal x"), None);
        assert_eq!(parse_goal_command("/compact"), None);
    }

    #[test]
    fn only_goal_work_is_stopped_by_a_goal_command() {
        use GoalCommand::*;
        let active = Some(GoalStatus::Active);
        assert!(goal_command_stops_active_run(&Set("x".into()), None));
        assert!(goal_command_stops_active_run(&Resume, None));
        assert!(goal_command_stops_active_run(&Clear, active));
        assert!(goal_command_stops_active_run(&Pause, active));
        assert!(!goal_command_stops_active_run(&Clear, None));
        assert!(!goal_command_stops_active_run(
            &Pause,
            Some(GoalStatus::Paused)
        ));
        assert!(!goal_command_stops_active_run(&Show, active));
    }

    #[test]
    fn only_a_stalled_goal_can_resume() {
        let mut goal = ProviderGoal::active("ship it", 2);
        assert!(!goal.can_resume());
        goal.status = GoalStatus::Blocked;
        assert!(goal.can_resume());
        goal.status = GoalStatus::Complete;
        assert!(!goal.can_resume());
    }
}
