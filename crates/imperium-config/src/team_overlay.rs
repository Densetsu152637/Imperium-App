//! The team layer: the joined repository's `settings.toml` applied over the settings in force, per
//! entry, after the files are layered.
//!
//! The repository is someone else's content. An entry applies by itself only where
//! [`sync_direction`] says it narrows; every other one waits for the user, who accepts it into
//! `team.toml`. Nothing here writes the user's files, so dropping a key or leaving the team takes
//! its effect away.

use std::path::Path;

use imperium_api::{PermissionRule, RuleAction};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::settings::{CatalogEntry, EndpointSettings, Settings};
use crate::{
    Budget, RuleSpelling, SYNC_UNITS, SyncChange, SyncClass, SyncRule, SyncScope, sync_direction,
    sync_row_id, valid_endpoint_id,
};

/// A value of the repository that the user accepted on this machine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TeamAccepted {
    pub unit: String,
    #[serde(default)]
    pub id: String,
    /// The repository's entry as JSON text; it applies only while the repository still holds it.
    pub value: String,
}

/// One team rule as written, which is also what an ignore mark stores and matches exactly.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamMark {
    /// `rules` for `permissions.rules`, `lists` for the allow, ask and deny lists.
    pub spelling: String,
    pub tool: String,
    #[serde(default)]
    pub pattern: String,
    /// `allow`, `ask` or `deny`.
    pub action: String,
}

/// One rule of the repository and whether it may decide here.
#[derive(Debug, Clone, PartialEq)]
pub struct TeamRuleState {
    pub mark: TeamMark,
    pub ignored: bool,
    /// False only for an allow the user has not accepted.
    pub accepted: bool,
}

/// The rule that the entry `incoming` of `unit` is, if it is a rule.
fn mark_of(unit: &str, incoming: &Json) -> Option<TeamMark> {
    if unit == "permissions.rules" {
        let text = |key: &str| incoming.get(key).and_then(Json::as_str);
        return Some(TeamMark {
            spelling: "rules".into(),
            tool: text("tool")?.into(),
            pattern: text("pattern").unwrap_or_default().into(),
            action: text("action")?.into(),
        });
    }
    let action = unit.strip_prefix("permissions.")?;
    let item = incoming.as_str()?;
    let (tool, pattern) = item
        .strip_suffix(')')
        .and_then(|item| item.split_once('('))
        .unwrap_or((item, ""));
    Some(TeamMark {
        spelling: "lists".into(),
        tool: tool.into(),
        pattern: pattern.into(),
        action: action.into(),
    })
}

/// Every rule the repository holds, in both spellings.
pub fn team_rules(copy: &TeamCopy) -> Vec<TeamRuleState> {
    let document = document(&copy.settings);
    let mut rules = Vec::new();
    for unit in SYNC_UNITS.iter().filter(|u| u.scope == SyncScope::Team) {
        let unit = unit.key;
        let Some(entries) = lookup(&document, unit).and_then(|v| unit_entries(unit, v)) else {
            continue;
        };
        for (id, incoming) in entries {
            let Some(mark) = mark_of(unit, &incoming) else {
                continue;
            };
            let accepted = mark.action != "allow"
                || copy.accepted.iter().any(|accepted| {
                    accepted.unit == unit
                        && accepted.id == id
                        && serde_json::from_str::<Json>(&accepted.value).ok()
                            == Some(incoming.clone())
                });
            rules.push(TeamRuleState {
                ignored: copy.ignored.contains(&mark),
                accepted,
                mark,
            });
        }
    }
    rules
}

/// What the layer reads of `<config>/team.toml`.
#[derive(Debug, Default, Clone, Deserialize)]
pub struct TeamCopy {
    pub name: String,
    pub commit: String,
    #[serde(default)]
    pub settings: String,
    #[serde(default)]
    pub accepted: Vec<TeamAccepted>,
    #[serde(default)]
    pub ignored: Vec<TeamMark>,
}

/// An entry of the repository that waits for the user.
#[derive(Debug, Clone, PartialEq)]
pub struct TeamChange {
    pub unit: &'static str,
    pub id: String,
    pub before: Option<Json>,
    /// What the entry would be.
    pub after: Json,
    /// What the repository holds, which an acceptance records.
    pub incoming: Json,
}

/// What [`apply_team`] did.
#[derive(Debug, Default)]
pub struct TeamOutcome {
    /// The unit and entry id of each value the team set.
    pub applied: Vec<(&'static str, String)>,
    pub waiting: Vec<TeamChange>,
}

/// Whether `unit` is a list of rule strings.
pub fn is_rule_list(unit: &str) -> bool {
    matches!(
        unit,
        "permissions.allow" | "permissions.ask" | "permissions.deny"
    )
}

/// The entries of a unit's value by their ids; a plain setting is one entry with an empty id.
pub fn unit_entries(unit: &str, value: &Json) -> Option<Vec<(String, Json)>> {
    match unit {
        "endpoints" => Some(
            value
                .as_object()?
                .iter()
                .map(|(name, row)| (name.clone(), row.clone()))
                .collect(),
        ),
        "models.catalog" | "budgets.limits" | "permissions.rules" => value
            .as_array()?
            .iter()
            .map(|row| Some((sync_row_id(unit, row)?, row.clone())))
            .collect(),
        unit if is_rule_list(unit) => value
            .as_array()?
            .iter()
            .map(|item| Some((item.as_str()?.to_string(), item.clone())))
            .collect(),
        _ => (value.is_boolean() || value.is_number() || value.is_string())
            .then(|| vec![(String::new(), value.clone())]),
    }
}

fn parse<T: DeserializeOwned>(unit: &str, value: &Json) -> Result<T, String> {
    serde_json::from_value(value.clone())
        .map_err(|_| format!("an entry of {unit} is not in the right shape"))
}

/// Whether the change of one entry applies at once or waits for the user.
pub fn classify_entry(
    unit: &str,
    before: Option<&Json>,
    after: &Json,
) -> Result<SyncClass, String> {
    Ok(match unit {
        "models.catalog" => {
            let before: Option<CatalogEntry> = before.map(|b| parse(unit, b)).transpose()?;
            let after: CatalogEntry = parse(unit, after)?;
            sync_direction(&SyncChange::Model {
                before: before.as_ref(),
                after: Some(&after),
            })
        }
        "budgets.limits" => {
            let before: Option<Budget> = before.map(|b| parse(unit, b)).transpose()?;
            let after: Budget = parse(unit, after)?;
            sync_direction(&SyncChange::Budget {
                before: before.as_ref(),
                after: Some(&after),
            })
        }
        "endpoints" => {
            let before: Option<EndpointSettings> = before.map(|b| parse(unit, b)).transpose()?;
            let after: EndpointSettings = parse(unit, after)?;
            sync_direction(&SyncChange::Endpoint {
                before: before.as_ref(),
                after: Some(&after),
            })
        }
        "permissions.rules" => {
            let rule = |value: &Json| {
                parse::<PermissionRule>(unit, value).map(|rule| SyncRule {
                    spelling: RuleSpelling::Rules,
                    action: rule.action,
                })
            };
            sync_direction(&SyncChange::Rule {
                before: before.map(rule).transpose()?,
                after: Some(rule(after)?),
            })
        }
        unit if is_rule_list(unit) => {
            let rule = SyncRule {
                spelling: RuleSpelling::Lists,
                action: match unit {
                    "permissions.allow" => RuleAction::Allow,
                    "permissions.ask" => RuleAction::Ask,
                    _ => RuleAction::Deny,
                },
            };
            sync_direction(&SyncChange::Rule {
                before: before.map(|_| rule),
                after: Some(rule),
            })
        }
        key => sync_direction(&SyncChange::Value(key)),
    })
}

/// What the entry would be with the `incoming` value over `current`. A model row or endpoint
/// keeps the fields the incoming one does not name, except that a key is never carried to a new
/// address.
pub fn merged_entry(unit: &str, current: Option<&Json>, incoming: Json) -> Json {
    if !matches!(unit, "models.catalog" | "endpoints") {
        return incoming;
    }
    let (Some(Json::Object(current)), Json::Object(new)) = (current, &incoming) else {
        return incoming;
    };
    let mut row = current.clone();
    if new
        .get("base_url")
        .is_some_and(|url| row.get("base_url") != Some(url))
    {
        row.remove("api_key");
    }
    row.extend(new.clone());
    Json::Object(row)
}

fn document(text: &str) -> Json {
    text.parse::<toml::Table>()
        .ok()
        .and_then(|table| serde_json::to_value(table).ok())
        .unwrap_or_default()
}

fn lookup<'a>(document: &'a Json, key: &str) -> Option<&'a Json> {
    key.split('.')
        .try_fold(document, |value, part| value.get(part))
}

/// What the repository's settings hold that a team may not set.
pub fn team_warnings(text: &str) -> Vec<String> {
    let document = document(text);
    SYNC_UNITS
        .iter()
        .filter(|unit| unit.scope != SyncScope::Team)
        .map(|unit| unit.key)
        .chain(["desktop"])
        .filter(|key| lookup(&document, key).is_some())
        .map(|key| format!("The team's {key} is not applied: a team cannot set it."))
        .collect()
}

fn value_of(settings: &Settings, unit: &str) -> Option<Json> {
    let permissions = &settings.permissions;
    match unit {
        "models.catalog" => serde_json::to_value(&settings.models.catalog),
        "endpoints" => serde_json::to_value(&settings.endpoints),
        "budgets.limits" => serde_json::to_value(&settings.budgets.limits),
        "permissions.rules" => serde_json::to_value(&permissions.rules),
        "permissions.allow" => serde_json::to_value(&permissions.allow),
        "permissions.ask" => serde_json::to_value(&permissions.ask),
        "permissions.deny" => serde_json::to_value(&permissions.deny),
        _ => return None,
    }
    .ok()
}

fn upsert<T: Serialize + DeserializeOwned>(
    rows: &mut Vec<T>,
    unit: &str,
    id: &str,
    after: &Json,
) -> Result<(), String> {
    let row: T = parse(unit, after)?;
    let found = rows.iter().position(|old| {
        serde_json::to_value(old)
            .ok()
            .and_then(|old| sync_row_id(unit, &old))
            .as_deref()
            == Some(id)
    });
    match found {
        Some(at) => rows[at] = row,
        None => rows.push(row),
    }
    Ok(())
}

fn set(settings: &mut Settings, unit: &str, id: &str, after: &Json) -> Result<(), String> {
    let permissions = &mut settings.permissions;
    let list = match unit {
        "models.catalog" => return upsert(&mut settings.models.catalog, unit, id, after),
        "budgets.limits" => return upsert(&mut settings.budgets.limits, unit, id, after),
        "permissions.rules" => return upsert(&mut permissions.rules, unit, id, after),
        "endpoints" => {
            settings
                .endpoints
                .insert(id.to_string(), parse(unit, after)?);
            return Ok(());
        }
        "permissions.allow" => &mut permissions.allow,
        "permissions.ask" => &mut permissions.ask,
        "permissions.deny" => &mut permissions.deny,
        _ => return Err(format!("a team cannot set {unit}")),
    };
    if !list.iter().any(|item| item == id) {
        list.push(id.to_string());
    }
    Ok(())
}

/// Lays the team's entries over `settings`. Applying it twice changes nothing more.
pub fn apply_team(settings: &mut Settings, copy: &TeamCopy) -> TeamOutcome {
    let document = document(&copy.settings);
    let mut outcome = TeamOutcome::default();
    for unit in SYNC_UNITS.iter().filter(|u| u.scope == SyncScope::Team) {
        let unit = unit.key;
        let Some(entries) = lookup(&document, unit).and_then(|v| unit_entries(unit, v)) else {
            continue;
        };
        for (id, incoming) in entries {
            if unit == "endpoints" && !valid_endpoint_id(&id) {
                continue;
            }
            if mark_of(unit, &incoming).is_some_and(|mark| copy.ignored.contains(&mark)) {
                continue;
            }
            let before = value_of(settings, unit)
                .and_then(|value| unit_entries(unit, &value))
                .and_then(|rows| rows.into_iter().find(|(row, _)| *row == id))
                .map(|(_, value)| value);
            let after = merged_entry(unit, before.as_ref(), incoming.clone());
            if before.as_ref() == Some(&after) {
                continue;
            }
            // An entry nothing can read is dropped, never applied.
            let Ok(class) = classify_entry(unit, before.as_ref(), &after) else {
                continue;
            };
            let accepted = copy.accepted.iter().any(|accepted| {
                accepted.unit == unit
                    && accepted.id == id
                    && serde_json::from_str::<Json>(&accepted.value).ok() == Some(incoming.clone())
            });
            if class == SyncClass::Narrow || accepted {
                if set(settings, unit, &id, &after).is_ok() {
                    outcome.applied.push((unit, id));
                }
            } else if class == SyncClass::Review {
                outcome.waiting.push(TeamChange {
                    unit,
                    id,
                    before,
                    after,
                    incoming,
                });
            }
        }
    }
    settings.drop_foreign_secret_references();
    outcome
}

/// Where the copy before the last one written is kept, beside `team.toml`.
pub const TEAM_PREVIOUS_FILE: &str = "team.toml.previous";

/// [`apply_team`] with the copy in `config_dir`, or nothing when no team is joined. A copy that
/// is damaged or cannot be read does not mean "no team": the one before it stays in force.
pub fn apply_team_file(
    config_dir: &Path,
    settings: &mut Settings,
) -> Option<(TeamCopy, TeamOutcome)> {
    let read = |name: &str| -> Result<TeamCopy, Option<String>> {
        let text = std::fs::read_to_string(config_dir.join(name)).map_err(|error| {
            (error.kind() != std::io::ErrorKind::NotFound).then(|| error.to_string())
        })?;
        toml::from_str(&text).map_err(|error| Some(error.to_string()))
    };
    let copy = match read("team.toml") {
        Ok(copy) => copy,
        Err(None) => return None,
        Err(Some(error)) => match read(TEAM_PREVIOUS_FILE) {
            Ok(copy) => {
                tracing::warn!(%error, "the team file cannot be read; its previous copy applies");
                copy
            }
            Err(_) => {
                tracing::error!(%error, "the team file cannot be read; its rules are not in force");
                return None;
            }
        },
    };
    let outcome = apply_team(settings, &copy);
    Some((copy, outcome))
}

/// Which team set the value of `key` (or of something inside it), for `config explain`.
pub fn team_explain(config_dir: &Path, settings: &Settings, key: &str) -> Option<String> {
    let (copy, outcome) = apply_team_file(config_dir, &mut settings.clone())?;
    let within = |a: &str, b: &str| a == b || a.starts_with(&format!("{b}."));
    let ids: Vec<&str> = outcome
        .applied
        .iter()
        .filter(|(unit, id)| {
            within(unit, key) || within(key, &format!("{unit}.{id}")) || key == *unit
        })
        .map(|(_, id)| id.as_str())
        .collect();
    let mut lines = Vec::new();
    if !ids.is_empty() {
        lines.push(format!(
            "{key}: set by team {} at commit {} ({})",
            copy.name,
            copy.commit,
            ids.join(", ")
        ));
    }
    for rule in team_rules(&copy) {
        let mark = &rule.mark;
        if key != format!("permissions.{}", mark.action) {
            continue;
        }
        let state = if rule.ignored {
            "ignored"
        } else if !rule.accepted {
            "not accepted"
        } else {
            "in force"
        };
        lines.push(format!(
            "{key}: team {} at commit {}: {}({}) [{}], {state}",
            copy.name, copy.commit, mark.tool, mark.pattern, mark.spelling
        ));
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, Layer};

    #[test]
    fn a_damaged_team_copy_is_not_read_as_no_team() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        std::fs::write(
            dir.path().join(TEAM_PREVIOUS_FILE),
            "name = \"ops\"\ncommit = \"abc\"\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("team.toml"), "").unwrap();
        let (copy, _) = apply_team_file(dir.path(), &mut settings).expect("the previous copy");
        assert_eq!(copy.name, "ops");

        std::fs::remove_file(dir.path().join("team.toml")).unwrap();
        assert!(apply_team_file(dir.path(), &mut settings).is_none());
    }

    #[test]
    fn a_team_deny_applies_in_either_spelling_until_it_is_ignored() {
        let text = "[permissions]\ndeny = [\"run_command(rm *)\"]\nallow = [\"read_file\"]\n\
                    [[permissions.rules]]\ntool = \"write_file\"\naction = \"deny\"\n";
        let mut team = copy(text);
        let mut applied = settings();
        apply_team(&mut applied, &team);
        assert_eq!(applied.permissions.deny, ["run_command(rm *)"]);
        assert!(applied.permissions.allow.is_empty());
        assert_eq!(applied.permissions.rules.len(), 1);
        let states = team_rules(&team);
        assert_eq!(states.len(), 3);
        assert!(
            states
                .iter()
                .all(|r| r.accepted == (r.mark.action != "allow"))
        );
        team.ignored = states.into_iter().map(|rule| rule.mark).collect();
        let mut ignored = settings();
        apply_team(&mut ignored, &team);
        assert!(ignored.permissions.deny.is_empty() && ignored.permissions.rules.is_empty());
        assert!(team_rules(&team).iter().all(|rule| rule.ignored));
    }

    fn settings() -> Settings {
        Config::from_layers([Layer::defaults()]).settings().unwrap()
    }

    fn copy(text: &str) -> TeamCopy {
        TeamCopy {
            name: "crew".into(),
            commit: "abc".into(),
            settings: text.into(),
            accepted: Vec::new(),
            ignored: Vec::new(),
        }
    }

    #[test]
    fn a_deny_applies_an_allow_waits_and_accepting_it_lasts_while_the_repository_holds_it() {
        let text = "[permissions]\ndeny = [\"Bash(curl *)\"]\nallow = [\"Bash(ls *)\"]\n";
        let mut team = copy(text);
        let mut now = settings();
        let outcome = apply_team(&mut now, &team);
        assert!(now.permissions.deny.contains(&"Bash(curl *)".to_string()));
        assert!(!now.permissions.allow.contains(&"Bash(ls *)".to_string()));
        let waiting = &outcome.waiting[0];
        assert_eq!(waiting.unit, "permissions.allow");
        team.accepted.push(TeamAccepted {
            unit: waiting.unit.into(),
            id: waiting.id.clone(),
            value: waiting.incoming.to_string(),
        });
        let mut next = settings();
        apply_team(&mut next, &team);
        assert!(next.permissions.allow.contains(&"Bash(ls *)".to_string()));
        team.settings = String::new();
        let mut gone = settings();
        apply_team(&mut gone, &team);
        assert!(!gone.permissions.allow.contains(&"Bash(ls *)".to_string()));
    }

    #[test]
    fn pets_and_desktop_are_not_applied_and_are_warned_about() {
        let text = "[pets]\npet = \"cat\"\n[desktop.settings]\ntheme = \"dark\"\n";
        let before = settings();
        let mut after = before.clone();
        let outcome = apply_team(&mut after, &copy(text));
        assert!(outcome.applied.is_empty() && outcome.waiting.is_empty());
        assert_eq!(after.pets.pet, before.pets.pet);
        assert_eq!(team_warnings(text).len(), 2);
    }
}
