use std::fmt::Write;

use fleet_types::MessageId;
use fleetd::mailbox::thread::ThreadView;
use serde_json::Value;

const PAGE: &str = include_str!("assets/index.html");

pub(crate) fn dashboard(data: &Value) -> String {
    let mut out = PAGE.to_owned();
    section(&mut out, "routing", "Router and quota");
    table(
        &mut out,
        &data["routing"],
        &[
            ("Time", "/at"),
            ("Project", "/project"),
            ("Selected agent", "/chosen"),
            ("Eligible", "/eligible"),
            ("Candidates", "/candidates"),
        ],
    );
    out.push_str("<h3>Account quota</h3>");
    table(
        &mut out,
        &data["presence"],
        &[
            ("Host", "/host"),
            ("Participant", "/participant"),
            ("Account", "/account_label"),
            ("5-hour meter", "/meters/5h"),
            ("7-day meter", "/meters/7d"),
        ],
    );
    out.push_str("<h3>Holds</h3>");
    table(
        &mut out,
        &data["holds"]["rows"],
        &[
            ("Target", "/target/value"),
            ("Project", "/project"),
            ("Reason", "/reason/value"),
            ("Source", "/source"),
            ("Waiting", "/waiting"),
        ],
    );
    out.push_str("<div>Stale hold sources ");
    value(&mut out, &data["holds"]["stale_sources"]);
    out.push_str("</div></section>");

    section(&mut out, "gates", "Gates and verdicts");
    table(
        &mut out,
        &data["gates"],
        &[
            ("Project", "/assessment/key/project"),
            ("Lane", "/assessment/key/lane"),
            ("Revision", "/assessment/key/revision"),
            ("Tier", "/assessment/tier"),
            ("Required", "/assessment/required"),
            ("Verdict", "/verdict"),
            ("Evidence", "/evidence"),
        ],
    );
    out.push_str("</section>");

    section(&mut out, "train", "Merge train");
    out.push_str("<p>Free slots ");
    value(&mut out, &data["train"]["free_slots"]);
    out.push_str("</p>");
    table(
        &mut out,
        &data["train"]["queue"],
        &[
            ("Lane", "/lane"),
            ("Areas", "/areas"),
            ("State", "/state"),
            ("Wait reason", "/reason"),
        ],
    );
    out.push_str("<h3>Area locks</h3>");
    table(
        &mut out,
        &data["train"]["area_locks"],
        &[("Area", "/area"), ("Lane", "/lane")],
    );
    out.push_str("<h3>Batch checks</h3>");
    table(
        &mut out,
        &data["train"]["batches"],
        &[
            ("Members", "/members"),
            ("State", "/state"),
            ("Evidence", "/evidence"),
            ("Split", "/children"),
        ],
    );
    out.push_str("<h3>Recorded proposals</h3>");
    table(
        &mut out,
        &data["train"]["proposals"],
        &[
            ("Proposal", "/id"),
            ("Project", "/proposal/project"),
            ("Base", "/proposal/base"),
            ("Batch evidence", "/proposal/batch_evidence"),
            ("Steps", "/proposal/steps"),
        ],
    );
    out.push_str("</section>");

    section(&mut out, "presence", "Presence");
    table(
        &mut out,
        &data["presence"],
        &[
            ("Host", "/host"),
            ("Lane", "/lane"),
            ("Participant", "/participant"),
            ("State", "/state"),
            ("Heartbeat age (s)", "/heartbeat_age"),
            ("Workflow", "/workflow"),
            ("Model", "/model"),
            ("Account", "/account_label"),
            ("Identity", "/identity"),
            ("Flags", "/flags"),
        ],
    );
    out.push_str("</section>");

    section(&mut out, "threads", "Mailbox threads");
    threads(&mut out, &data["threads"]);
    out.push_str("</section>");

    section(&mut out, "questions", "Owner questions");
    table(
        &mut out,
        &data["questions"],
        &[
            ("Question", "/id"),
            ("Text", "/text"),
            ("Asked at", "/asked_at"),
        ],
    );
    out.push_str("</section>");

    section(&mut out, "report", "Morning report");
    if data["morning_report"]["url"].is_string() {
        out.push_str("<p><a href=\"/morning-report\">Open recorded report</a></p>");
    } else {
        out.push_str("<p class=\"empty\">No recorded report available</p>");
    }
    out.push_str("</section>");

    section(&mut out, "hosts", "Hosts");
    table(
        &mut out,
        &data["hosts"],
        &[
            ("Host", "/name"),
            ("Status", "/status"),
            ("Age (s)", "/age_secs"),
        ],
    );
    out.push_str("</section>");
    finish(out)
}

pub(crate) fn thread(view: &ThreadView) -> String {
    let mut out = PAGE.to_owned();
    section(&mut out, "thread", "Mailbox thread");
    out.push_str("<pre>");
    escape(&mut out, &view.render_text());
    out.push_str("</pre></section>");
    finish(out)
}

fn threads(out: &mut String, rows: &Value) {
    let Some(rows) = rows.as_array().filter(|rows| !rows.is_empty()) else {
        out.push_str("<p class=\"empty\">No records available</p>");
        return;
    };
    out.push_str("<ul>");
    for row in rows {
        out.push_str("<li>");
        if let Some(id) = row["id"]
            .as_str()
            .and_then(|id| id.parse::<MessageId>().ok())
        {
            let _ = write!(out, "<a href=\"/threads/{id}\">{id}</a>");
        } else {
            value(out, &row["id"]);
        }
        out.push_str(" · ");
        value(out, &row["first"]);
        out.push_str(" / ");
        value(out, &row["second"]);
        if !row["paused_at"].is_null() {
            out.push_str(" · paused at ");
            value(out, &row["paused_at"]);
        }
        out.push_str("</li>");
    }
    out.push_str("</ul>");
}

pub(crate) fn report(text: &str) -> String {
    let mut out = PAGE.to_owned();
    section(&mut out, "report", "Morning report");
    out.push_str("<pre>");
    escape(&mut out, text);
    out.push_str("</pre></section>");
    finish(out)
}

fn finish(mut out: String) -> String {
    out.push_str("</main></body></html>\n");
    out
}

fn section(out: &mut String, id: &str, title: &str) {
    let _ = write!(out, "<section id=\"{id}\"><h2>{title}</h2>");
}

fn table(out: &mut String, rows: &Value, columns: &[(&str, &str)]) {
    let Some(rows) = rows.as_array().filter(|rows| !rows.is_empty()) else {
        out.push_str("<p class=\"empty\">No records available</p>");
        return;
    };
    out.push_str("<div class=\"table-wrap\"><table><thead><tr>");
    for (title, _) in columns {
        let _ = write!(out, "<th scope=\"col\">{title}</th>");
    }
    out.push_str("</tr></thead><tbody>");
    for row in rows {
        out.push_str("<tr>");
        for (_, path) in columns {
            out.push_str("<td>");
            value(out, row.pointer(path).unwrap_or(&Value::Null));
            out.push_str("</td>");
        }
        out.push_str("</tr>");
    }
    out.push_str("</tbody></table></div>");
}

fn value(out: &mut String, item: &Value) {
    match item {
        Value::Null => out.push('—'),
        Value::Bool(flag) => out.push_str(if *flag { "Yes" } else { "No" }),
        Value::Number(number) => {
            let _ = write!(out, "{number}");
        }
        Value::String(text) => escape(out, text),
        Value::Array(items) if items.is_empty() => out.push('—'),
        Value::Array(items) => {
            out.push_str("<ul>");
            for item in items {
                out.push_str("<li>");
                value(out, item);
                out.push_str("</li>");
            }
            out.push_str("</ul>");
        }
        Value::Object(items) => {
            out.push_str("<dl>");
            for (key, item) in items {
                out.push_str("<dt>");
                escape(out, key);
                out.push_str("</dt><dd>");
                value(out, item);
                out.push_str("</dd>");
            }
            out.push_str("</dl>");
        }
    }
}

fn escape(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '\n' | '\t' => out.push(ch),
            ch if ch.is_control() => out.extend(ch.escape_default()),
            _ => out.push(ch),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn renders_the_markup_corpus_as_text_in_every_panel() {
        for (sample, escaped) in [
            ("<sample>", "&lt;sample&gt;"),
            ("\"'&", "&quot;&#39;&amp;"),
            ("&lt;sample&gt;", "&amp;lt;sample&amp;gt;"),
            (
                "<sample data-example=\"quoted\">",
                "&lt;sample data-example=&quot;quoted&quot;&gt;",
            ),
        ] {
            let data = json!({
                "routing": [{"project": sample}],
                "holds": {"rows": [{"reason": {"value": sample}}]},
                "gates": [{"assessment": {"key": {"lane": sample}}}],
                "train": {
                    "queue": [{"lane": sample}],
                    "area_locks": [{"area": sample}],
                    "batches": [{"children": [{sample: sample}]}],
                    "proposals": [{"proposal": {"steps": [sample]}}],
                },
                "presence": [{"participant": sample, "meters": {"5h": {"status": sample}}}],
                "threads": [{"id": sample}],
                "questions": [{"text": sample}],
                "morning_report": {"url": sample},
                "hosts": [{"name": sample}],
            });
            let html = dashboard(&data);
            for id in [
                "routing",
                "gates",
                "train",
                "presence",
                "threads",
                "questions",
                "hosts",
            ] {
                let panel = html
                    .split_once(&format!("<section id=\"{id}\">"))
                    .unwrap()
                    .1
                    .split_once("</section>")
                    .unwrap()
                    .0;
                assert!(panel.contains(escaped), "{id}");
                assert!(!panel.contains(sample), "{id}");
            }
            assert!(html.contains("href=\"/morning-report\""));
            assert!(!html.contains(&format!("href=\"{sample}\"")));
            let report = report(sample);
            assert!(report.contains(escaped));
            assert!(!report.contains(sample));
        }
    }
}
