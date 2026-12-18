use std::time::Duration;

use dnd_storage::Storage;
use dnd_telemetry::{Metrics, log_biz_event};
use teloxide::prelude::*;
use tracing::{info, warn};

use crate::bot::escape_html;
use crate::target::{ChatTarget, send_text_html};

fn is_chat_gone(err: &teloxide::RequestError) -> bool {
    let text = err.to_string().to_ascii_lowercase();
    text.contains("forbidden") || text.contains("chat not found") || text.contains("kicked")
}

const CHANGELOG: &str = include_str!("../../../CHANGELOG.md");
const CHANGELOG_LINK: &str = "<a href=\"https://github.com/websanya/ironscribe/blob/main/CHANGELOG.md\">Полный список изменений</a>";
const USER_NOTES_HEADING: &str = "### Для пользователей";
const FALLBACK_HEADING: &str = "### Added";

/// Current crate/workspace release version embedded at compile time.
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

fn version_parts(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some([major, minor, patch])
}

/// Iterate over `(version, section_body)` pairs in `CHANGELOG.md` (newest first).
fn releases() -> impl Iterator<Item = (&'static str, &'static str)> {
    CHANGELOG.split("\n## [").skip(1).filter_map(|section| {
        let (heading, notes) = section.split_once('\n')?;
        let (version, _) = heading.split_once(']')?;
        version_parts(version)?;
        Some((version, notes))
    })
}

/// Extract bullet points under `### Для пользователей` (or fallback `### Added`).
fn extract_user_notes(section: &str) -> Vec<&str> {
    for heading in [USER_NOTES_HEADING, FALLBACK_HEADING] {
        if let Some((_, tail)) = section.split_once(heading) {
            let mut lines = Vec::new();
            for line in tail.lines().skip(1) {
                let trimmed = line.trim();
                if trimmed.starts_with("### ") || trimmed.starts_with("## ") {
                    break;
                }
                if let Some(bullet) = trimmed.strip_prefix("- ") {
                    lines.push(bullet.trim());
                }
            }
            if !lines.is_empty() {
                return lines;
            }
        }
    }
    Vec::new()
}

/// Render inline Markdown (`code` and `[label](https://...)`) safely to Telegram HTML.
fn push_inline_html(out: &mut String, text: &str) {
    let mut rest = text;
    while !rest.is_empty() {
        let code_pos = rest.find('`');
        let link_pos = rest.find('[');
        if let Some(c) = code_pos
            && link_pos.is_none_or(|l| c < l)
        {
            let (before, after_open) = rest.split_at(c);
            let after_open = &after_open[1..];
            if let Some((literal, tail)) = after_open.split_once('`') {
                out.push_str(&escape_html(before));
                out.push_str("<code>");
                out.push_str(&escape_html(literal));
                out.push_str("</code>");
                rest = tail;
                continue;
            }
        }
        if let Some(l) = link_pos
            && let Some((label, url, tail)) = parse_md_link(&rest[l..])
        {
            out.push_str(&escape_html(&rest[..l]));
            if url.starts_with("https://") || url.starts_with("http://") {
                out.push_str("<a href=\"");
                out.push_str(&escape_html(url));
                out.push_str("\">");
                out.push_str(&escape_html(label));
                out.push_str("</a>");
            } else {
                out.push_str(&escape_html(label));
            }
            rest = tail;
            continue;
        }
        out.push_str(&escape_html(rest));
        break;
    }
}

fn parse_md_link(s: &str) -> Option<(&str, &str, &str)> {
    let rest = s.strip_prefix('[')?;
    let (label, after_label) = rest.split_once("](")?;
    let (url, tail) = after_label.split_once(')')?;
    Some((label, url, tail))
}

/// Format the latest `limit` releases for `/changelog` (calm `slovobot-pro` style).
#[must_use]
pub fn format_recent_changelog(limit: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    for (version, body) in releases() {
        let notes = extract_user_notes(body);
        if notes.is_empty() {
            continue;
        }
        out.push_str("<b>v");
        out.push_str(&escape_html(version));
        out.push_str("</b>\n");
        for item in notes {
            out.push_str("• ");
            push_inline_html(&mut out, item);
            out.push('\n');
        }
        out.push('\n');
        count += 1;
        if count >= limit {
            break;
        }
    }
    if count == 0 {
        out.push_str("Пока нет записей об обновлениях.\n\n");
    }
    out.push_str(CHANGELOG_LINK);
    out
}

/// Format the single-release announcement for `CURRENT_VERSION` (calm `slovobot-pro` style).
/// Returns `None` if `CURRENT_VERSION` has no user-facing notes in `CHANGELOG.md`.
#[must_use]
pub fn format_release_announcement(version: &str) -> Option<String> {
    let (_, body) = releases().find(|(v, _)| *v == version)?;
    let notes = extract_user_notes(body);
    if notes.is_empty() {
        return None;
    }
    let mut out = format!("<b>Ironscribe v{}</b>\n\n", escape_html(version));
    for item in notes {
        out.push_str("• ");
        push_inline_html(&mut out, item);
        out.push('\n');
    }
    out.push('\n');
    out.push_str(CHANGELOG_LINK);
    Some(out)
}

/// Background startup task: delivers a one-time release announcement to all
/// active group chats subscribed to changelog updates that have not yet seen
/// `CURRENT_VERSION`.
pub async fn announce_current_release(
    bot: Bot,
    storage: std::sync::Arc<dyn Storage>,
    metrics: std::sync::Arc<Metrics>,
) {
    tokio::time::sleep(Duration::from_secs(10)).await;
    let Some(text) = format_release_announcement(CURRENT_VERSION) else {
        info!(
            version = CURRENT_VERSION,
            "no user-facing changelog entry for current version, skipping startup announcement"
        );
        return;
    };

    let chats = match storage.list_chats_needing_changelog(CURRENT_VERSION).await {
        Ok(list) => list,
        Err(err) => {
            warn!(error = %err, "failed to list chats needing changelog announcement");
            return;
        }
    };

    if chats.is_empty() {
        return;
    }

    info!(
        version = CURRENT_VERSION,
        chats = chats.len(),
        "announcing release changelog to subscribed chats"
    );

    for (chat_id, thread_id) in chats {
        let target = ChatTarget::from_db(chat_id, thread_id);
        match send_text_html(&bot, target, &text, None).await {
            Ok(_) => {
                if let Err(err) = storage
                    .mark_chat_changelog_announced(chat_id, CURRENT_VERSION)
                    .await
                {
                    warn!(chat_id, error = %err, "failed to mark changelog announced");
                } else {
                    metrics.record_changelog_announced();
                    log_biz_event("changelog_announced", chat_id, None, None, CURRENT_VERSION);
                }
            }
            Err(err) => {
                if is_chat_gone(&err) {
                    let _ = storage.mark_chat_left(chat_id).await;
                }
                warn!(
                    chat_id,
                    version = CURRENT_VERSION,
                    error = %err,
                    "failed to send release announcement to chat"
                );
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_changelog_and_formats_recent_releases() {
        let html = format_recent_changelog(2);
        assert!(html.contains(&format!("<b>v{CURRENT_VERSION}</b>")));
        assert_eq!(html.matches("<b>v").count(), 2);
        assert!(!html.contains('📜'));
        assert!(!html.contains('✨'));
        assert!(html.contains("Полный список изменений"));
    }

    #[test]
    fn inline_html_escapes_and_renders_code_and_links() {
        let mut out = String::new();
        push_inline_html(
            &mut out,
            "Команда `/cleanup 300` <tag> и [сайт](https://example.com)",
        );
        assert_eq!(
            out,
            "Команда <code>/cleanup 300</code> &lt;tag&gt; и <a href=\"https://example.com\">сайт</a>"
        );
    }
}
