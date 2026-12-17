use std::collections::HashMap;

use gpui::SharedString;

use crate::chrome_bridge::truncate_chars;

#[derive(Clone, Debug)]
pub(crate) struct SlashCmd {
    pub(crate) name: SharedString,
    pub(crate) description: SharedString,
    pub(crate) source: &'static str,
}

pub(crate) fn extract_md_description(content: &str) -> String {
    let mut lines = content.lines();
    if lines.next().is_some_and(|l| l.trim() == "---") {
        for l in lines.by_ref() {
            let trimmed = l.trim();
            if trimmed == "---" {
                break;
            }
            if let Some(rest) = trimmed.strip_prefix("description:") {
                let cleaned = rest
                    .trim()
                    .trim_matches(|c| c == '"' || c == '\'')
                    .trim();
                if !cleaned.is_empty() {
                    return truncate_chars(cleaned, 96);
                }
            }
        }
    }
    for l in content.lines() {
        let t = l.trim();
        if t.is_empty() || t == "---" || t.starts_with('#') {
            continue;
        }
        return truncate_chars(t, 96);
    }
    String::new()
}

pub(crate) fn scan_claude_dir(
    base: &std::path::Path,
    cmd_source: &'static str,
    skill_source: &'static str,
    out: &mut Vec<SlashCmd>,
) {
    let commands_dir = base.join("commands");
    if let Ok(entries) = std::fs::read_dir(&commands_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("md") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if stem.starts_with('.') {
                continue;
            }
            let desc = std::fs::read_to_string(&path)
                .map(|c| extract_md_description(&c))
                .unwrap_or_default();
            out.push(SlashCmd {
                name: format!("/{stem}").into(),
                description: desc.into(),
                source: cmd_source,
            });
        }
    }

    let skills_dir = base.join("skills");
    if let Ok(entries) = std::fs::read_dir(&skills_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(dir_name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if dir_name.starts_with('.') {
                continue;
            }
            let skill_md = path.join("SKILL.md");
            if !skill_md.is_file() {
                continue;
            }
            let desc = std::fs::read_to_string(&skill_md)
                .map(|c| extract_md_description(&c))
                .unwrap_or_default();
            out.push(SlashCmd {
                name: format!("/{dir_name}").into(),
                description: desc.into(),
                source: skill_source,
            });
        }
    }
}

pub(crate) fn load_global_slash_commands() -> Vec<SlashCmd> {
    let builtins: &[(&str, &str)] = &[
        ("/clear", "Clear conversation history and free up context"),
        ("/compact", "Compact conversation context with optional instructions"),
        ("/config", "Open settings / configuration view"),
        ("/context", "Inspect current token & context window usage"),
        ("/cost", "Show session token usage and cost summary"),
        ("/doctor", "Run diagnostics on Claude Code installation"),
        ("/effort", "Set model reasoning effort level"),
        ("/export", "Export conversation transcript to file or clipboard"),
        ("/help", "Show available commands and keybindings"),
        ("/init", "Initialize CLAUDE.md project memory in this repo"),
        ("/login", "Switch or re-authenticate Claude account"),
        ("/logout", "Sign out of current Claude account"),
        ("/mcp", "Inspect and manage connected MCP servers"),
        ("/memory", "Edit project or user CLAUDE.md memory files"),
        ("/model", "Switch active Claude model"),
        ("/permissions", "View or edit tool allow/deny rules"),
        ("/plan", "Enter plan mode to design before editing"),
        ("/rename", "Rename this Claude Code session"),
        ("/resume", "Resume a previous conversation"),
        ("/review", "Review pending git changes or pull request"),
        ("/status", "Show session status, version, account, and MCP state"),
        ("/tasks", "List and manage background tasks"),
        ("/theme", "Change terminal color theme"),
        ("/usage", "Show plan rate limits and usage quotas"),
        ("/vim", "Toggle Vim keybindings in prompt editor"),
        ("/voice", "Toggle push-to-talk Hold-Space voice dictation"),
    ];

    let mut by_name: HashMap<String, SlashCmd> = HashMap::new();
    for (name, desc) in builtins {
        by_name.insert(
            (*name).to_string(),
            SlashCmd {
                name: (*name).into(),
                description: (*desc).into(),
                source: "builtin",
            },
        );
    }

    if let Some(home) = std::env::var_os("HOME") {
        let mut custom = Vec::new();
        scan_claude_dir(&std::path::PathBuf::from(home).join(".claude"), "cmd", "skill", &mut custom);
        for cmd in custom {
            by_name.insert(cmd.name.to_string(), cmd);
        }
    }

    let mut out: Vec<SlashCmd> = by_name.into_values().collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub(crate) fn load_project_slash_commands(cwd: &str) -> Vec<SlashCmd> {
    if cwd.is_empty() {
        return Vec::new();
    }
    let claude_dir = std::path::Path::new(cwd).join(".claude");
    if !claude_dir.is_dir() {
        return Vec::new();
    }
    let mut out = Vec::new();
    scan_claude_dir(&claude_dir, "project", "project", &mut out);
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub(crate) fn extract_live_slash_query(screen: &str) -> Option<String> {
    for line in screen
        .lines()
        .rev()
        .filter(|l| !l.trim().is_empty())
        .take(18)
    {
        let trimmed = line.trim_start();
        if trimmed.starts_with("─") || trimmed.starts_with("› Message from") {
            continue;
        }
        let rest_opt = trimmed
            .strip_prefix('❯')
            .or_else(|| trimmed.strip_prefix('›'))
            .or_else(|| trimmed.strip_prefix('>'));
        let Some(rest_raw) = rest_opt else {
            continue;
        };
        let rest = rest_raw.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{00a0}');
        let rest = rest.trim_end();
        if !rest.starts_with('/') || rest.chars().any(char::is_whitespace) {
            return None;
        }
        let after = &rest[1..];
        if after
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.'))
        {
            return Some(rest.to_string());
        }
        return None;
    }
    None
}

pub(crate) fn filter_slash_commands(all: &[SlashCmd], query: &str, limit: usize) -> Vec<SlashCmd> {
    let q = query.trim_start_matches('/').to_lowercase();
    let mut scored: Vec<(u8, &SlashCmd)> = Vec::new();
    for cmd in all {
        let stem = cmd.name.trim_start_matches('/').to_lowercase();
        if q.is_empty() {
            scored.push((0, cmd));
        } else if stem == q {
            scored.push((0, cmd));
        } else if stem.starts_with(&q) {
            scored.push((1, cmd));
        } else if stem.contains(&q) {
            scored.push((2, cmd));
        } else if cmd.description.to_lowercase().contains(&q) {
            scored.push((3, cmd));
        }
    }
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, c)| c.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_md_description_reads_frontmatter_or_first_line() {
        let with_fm = "---\nname: build\ndescription: \"Build from spec\"\n---\n# Heading\nBody";
        assert_eq!(extract_md_description(with_fm), "Build from spec");

        let plain = "# Title\n\nFirst content line\nSecond line";
        assert_eq!(extract_md_description(plain), "First content line");
    }

    #[test]
    fn extract_live_slash_query_detects_prompt_and_ignores_non_prompt() {
        assert_eq!(
            extract_live_slash_query("output\n────────\n❯ /comp"),
            Some("/comp".to_string())
        );
        assert_eq!(
            extract_live_slash_query("› /voice"),
            Some("/voice".to_string())
        );
        assert_eq!(extract_live_slash_query("plain text /comp"), None);
        assert_eq!(extract_live_slash_query("❯ hello world"), None);
        assert_eq!(extract_live_slash_query("❯ /comp extra"), None);
    }

    #[test]
    fn filter_slash_commands_ranks_prefix_ahead_of_substring_and_limits() {
        let all = vec![
            SlashCmd {
                name: "/my-compact".into(),
                description: "Contains compact".into(),
                source: "cmd",
            },
            SlashCmd {
                name: "/compact".into(),
                description: "Compact context".into(),
                source: "builtin",
            },
            SlashCmd {
                name: "/clear".into(),
                description: "Clear history".into(),
                source: "builtin",
            },
            SlashCmd {
                name: "/compact-all".into(),
                description: "Compact all".into(),
                source: "skill",
            },
        ];

        let res = filter_slash_commands(&all, "/comp", 2);
        assert_eq!(res.len(), 2);
        assert_eq!(res[0].name.as_ref(), "/compact");
        assert_eq!(res[1].name.as_ref(), "/compact-all");
    }
}
