//! Account billing and usage reporting.
//!
//! Fetches the authenticated Kagi billing settings page with session-token auth
//! and parses the current plan, AI-cost allowance, renewal metadata, and daily
//! calendar-month usage.

use reqwest::{StatusCode, header};
use scraper::{Html, Selector};
use serde::Serialize;

use crate::error::KagiError;
use crate::http;

const KAGI_BILLING_PATH: &str = "/settings/billing";
const TEXT_CANDIDATE_LIMIT: usize = 512;
const AI_COST_LABELS: [&str; 2] = ["total ai cost this period", "ai usage (usd)"];
const ACCOUNT_BALANCE_LABELS: [&str; 2] = ["account balance", "saldo"];
const NEXT_RENEWAL_LABELS: [&str; 2] = ["next renewal is", "neste fornyelse er"];

/// Account billing and calendar-month usage reported by Kagi.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct UsageReport {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    pub ai_cost: Option<AiCostUsage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_balance_usd: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_renewal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_period: Option<String>,
    pub daily_usage: Vec<DailyUsage>,
}

/// AI cost consumed and included allowance, in USD.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AiCostUsage {
    pub used_usd: f64,
    pub limit_usd: f64,
}

/// One row from the billing page's calendar-month usage table.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DailyUsage {
    pub date: String,
    pub searches: u64,
    pub ai_cost_usd: f64,
}

/// Fetches and parses the authenticated Kagi billing page.
///
/// # Errors
///
/// Returns authentication errors for a missing or expired session token,
/// and network errors for failed HTTP requests.
pub async fn execute_usage(session_token: &str) -> Result<UsageReport, KagiError> {
    let session_token = session_token.trim();
    if session_token.is_empty() {
        return Err(KagiError::Auth(
            "missing Kagi session token (expected KAGI_SESSION_TOKEN)".to_string(),
        ));
    }

    let response = http::client_20s()?
        .get(http::kagi_url(KAGI_BILLING_PATH))
        .header(header::COOKIE, format!("kagi_session={session_token}"))
        .header(header::ACCEPT, "text/html")
        .send()
        .await
        .map_err(http::map_transport_error)?;

    let status = response.status();
    let final_path = response.url().path().to_ascii_lowercase();
    if final_path.contains("/login") || final_path.contains("/signin") {
        return Err(KagiError::Auth(
            "invalid or expired Kagi session token for billing usage".to_string(),
        ));
    }

    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        return Err(KagiError::Auth(format!(
            "invalid or expired Kagi session token for billing usage: HTTP {status}"
        )));
    }

    if !status.is_success() {
        let body = http::read_error_body(response, "billing usage").await;
        let redacted_body = body.replace(session_token, "<redacted>");
        let suffix = http::error_body_suffix(&redacted_body);
        let message = if status.is_server_error() {
            format!("Kagi billing server error: HTTP {status}{suffix}")
        } else {
            format!("unexpected Kagi billing response status: HTTP {status}{suffix}")
        };
        return Err(KagiError::Network(message));
    }

    let body = response.text().await.map_err(|error| {
        KagiError::Network(format!(
            "failed to read Kagi billing response body: {error}"
        ))
    })?;

    // Reuse the shared AND-based detector: the real billing page contains
    // "Welcome to Kagi" in its footer, so an OR over markers would reject
    // every successful authenticated response.
    if crate::api::looks_like_logged_out_page(&body) {
        return Err(KagiError::Auth(
            "invalid or expired Kagi session token for billing usage".to_string(),
        ));
    }

    parse_usage_html(&body)
}

/// Formats a usage report for human-readable terminal output.
pub fn format_pretty(report: &UsageReport) -> String {
    let mut lines = Vec::new();

    if let Some(plan) = report.plan.as_deref() {
        lines.push(format!("Plan: {plan}"));
    }
    if let Some(ai_cost) = &report.ai_cost {
        lines.push(format!(
            "AI cost: ${:.2} / ${:.2}",
            ai_cost.used_usd, ai_cost.limit_usd
        ));
    }
    if let Some(balance) = report.account_balance_usd {
        lines.push(format!("Account balance: ${balance:.2}"));
    }
    if let Some(next_renewal) = report.next_renewal.as_deref() {
        lines.push(format!("Next renewal: {next_renewal}"));
    }
    if let Some(period) = report.usage_period.as_deref() {
        lines.push(format!("Usage period: {period}"));
    }

    if !report.daily_usage.is_empty() {
        lines.push(String::new());
        lines.push(format!(
            "{:<10}  {:>10}  {:>13}",
            "Date", "Searches", "AI cost (USD)"
        ));
        for row in &report.daily_usage {
            lines.push(format!(
                "{:<10}  {:>10}  {:>13.3}",
                row.date, row.searches, row.ai_cost_usd
            ));
        }
    }

    lines.join("\n")
}

/// Parses billing-page HTML into a structured usage report.
fn parse_usage_html(html: &str) -> Result<UsageReport, KagiError> {
    let document = Html::parse_document(html);
    let candidates = text_candidates(&document);

    // Labels follow the account's interface language, so each labelled field
    // falls back to the page's language-independent markup when no known
    // label matches.
    let report = UsageReport {
        plan: extract_plan(&candidates),
        ai_cost: extract_ai_cost(&candidates).or_else(|| extract_ai_cost_from_count_box(&document)),
        account_balance_usd: extract_first_decimal_after_label(
            &candidates,
            &ACCOUNT_BALANCE_LABELS,
        )
        .or_else(|| extract_balance_from_count_box(&document)),
        next_renewal: extract_text_after_label(&candidates, &NEXT_RENEWAL_LABELS)
            .and_then(|text| extract_iso_date(&text))
            .or_else(|| extract_renewal_from_footer(&document)),
        usage_period: extract_usage_period(&candidates),
        daily_usage: parse_daily_usage(&document),
    };

    if report.ai_cost.is_none()
        && report.account_balance_usd.is_none()
        && report.next_renewal.is_none()
        && report.daily_usage.is_empty()
    {
        return Err(KagiError::Parse(
            "Kagi billing page did not contain recognized usage details; the page layout may have changed"
                .to_string(),
        ));
    }

    Ok(report)
}

/// Collects short, normalized visible-text candidates from the page.
fn text_candidates(document: &Html) -> Vec<String> {
    let selector = Selector::parse("body *").expect("static selector should parse");
    let mut candidates = Vec::new();

    for element in document.select(&selector) {
        if matches!(
            element.value().name(),
            "script" | "style" | "noscript" | "svg" | "path"
        ) {
            continue;
        }

        let text = normalize_space(&element.text().collect::<Vec<_>>().join(" "));
        if text.is_empty() || text.len() > TEXT_CANDIDATE_LIMIT || candidates.contains(&text) {
            continue;
        }
        candidates.push(text);
    }

    candidates.sort_by_key(String::len);
    candidates
}

/// Extracts the current AI cost and included limit from text candidates.
///
/// Handles both known page layouts: the legacy
/// `Total AI cost this period (USD) $X / $Y` text and the newer
/// `AI usage (USD)` box whose `$X` and `/Y` render in separate elements but
/// aggregate into one ancestor candidate.
fn extract_ai_cost(candidates: &[String]) -> Option<AiCostUsage> {
    candidates.iter().find_map(|candidate| {
        let tail = slice_after_label(candidate, &AI_COST_LABELS)?;
        let values = decimal_values(tail);
        if values.len() < 2 {
            return None;
        }
        Some(AiCostUsage {
            used_usd: values[0],
            limit_usd: values[1],
        })
    })
}

/// Extracts the AI cost from the billing count box without relying on its
/// localized title.
///
/// The paid-plan AI usage box renders `<span>$used</span>/limit`; it is the
/// only count box whose value is a dollar amount over a limit. Starter count
/// boxes (`3/300`) carry no currency sign, and a balance box (`$0.07`) has no
/// limit, so neither is mistaken for AI cost.
fn extract_ai_cost_from_count_box(document: &Html) -> Option<AiCostUsage> {
    let selector = Selector::parse(".billing_box_count_num").expect("static selector should parse");
    document.select(&selector).find_map(|element| {
        let text = normalize_space(&element.text().collect::<Vec<_>>().join(" "));
        if !text.starts_with('$') || !text.contains('/') {
            return None;
        }
        let values = decimal_values(&text);
        if values.len() != 2 {
            return None;
        }
        Some(AiCostUsage {
            used_usd: values[0],
            limit_usd: values[1],
        })
    })
}

/// Extracts the account balance from a bare-currency billing count box without
/// relying on its localized title.
///
/// A balance box renders a single dollar amount (`$0.07`) with no limit, which
/// distinguishes it from the AI usage box (`$used/limit`) and the Starter count
/// boxes (`3/300`). Used only when the labelled lookup found nothing, so an
/// English or Norwegian page still reports the labelled value.
fn extract_balance_from_count_box(document: &Html) -> Option<f64> {
    let selector = Selector::parse(".billing_box_count_num").expect("static selector should parse");
    document.select(&selector).find_map(|element| {
        let text = normalize_space(&element.text().collect::<Vec<_>>().join(" "));
        if !text.starts_with('$') || text.contains('/') {
            return None;
        }
        let values = decimal_values(&text);
        if values.len() != 1 {
            return None;
        }
        Some(values[0])
    })
}

/// Extracts the renewal date from the billing box footer without relying on
/// its localized sentence (`Next renewal is <b>YYYY-MM-DD</b>`).
fn extract_renewal_from_footer(document: &Html) -> Option<String> {
    let selector = Selector::parse(".billing_box_footer b, .billing_box_footer strong")
        .expect("static selector should parse");
    document.select(&selector).find_map(|element| {
        extract_iso_date(&normalize_space(
            &element.text().collect::<Vec<_>>().join(" "),
        ))
    })
}

/// Extracts the first decimal value following a case-insensitive label.
fn extract_first_decimal_after_label(candidates: &[String], labels: &[&str]) -> Option<f64> {
    candidates.iter().find_map(|candidate| {
        slice_after_label(candidate, labels)
            .and_then(|tail| decimal_values(tail).into_iter().next())
    })
}

/// Extracts non-empty text following a case-insensitive label.
fn extract_text_after_label(candidates: &[String], labels: &[&str]) -> Option<String> {
    candidates.iter().find_map(|candidate| {
        let tail = slice_after_label(candidate, labels)?.trim();
        (!tail.is_empty()).then_some(tail.to_string())
    })
}

/// Returns the portion of text after the first matching case-insensitive label.
fn slice_after_label<'a>(text: &'a str, labels: &[&str]) -> Option<&'a str> {
    let lower = text.to_ascii_lowercase();
    labels.iter().find_map(|label| {
        let offset = lower.find(label)?;
        Some(&text[offset + label.len()..])
    })
}

/// Extracts the plan name from a monthly or yearly price description.
fn extract_plan(candidates: &[String]) -> Option<String> {
    candidates.iter().find_map(|candidate| {
        let lower = candidate.to_ascii_lowercase();
        if !lower.contains("per month") && !lower.contains("per year") {
            return None;
        }

        let boundary = candidate
            .char_indices()
            .find_map(|(index, character)| {
                (character.is_ascii_digit() || matches!(character, '$' | '€' | '£'))
                    .then_some(index)
            })
            .unwrap_or(candidate.len());
        let mut plan = candidate[..boundary]
            .trim_matches(|character: char| {
                character.is_whitespace() || matches!(character, ':' | '-' | '–' | '—')
            })
            .to_string();

        for prefix in ["Switch Plan", "Current Plan"] {
            if let Some(stripped) = plan.strip_prefix(prefix) {
                plan = stripped.trim().to_string();
            }
        }

        (!plan.is_empty()).then_some(plan)
    })
}

/// Extracts a calendar-month heading such as `December 2025`.
fn extract_usage_period(candidates: &[String]) -> Option<String> {
    const MONTHS: [&str; 12] = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];

    candidates.iter().find_map(|candidate| {
        let words = candidate.split_whitespace().collect::<Vec<_>>();
        if words.len() != 2
            || !MONTHS
                .iter()
                .any(|month| words[0].eq_ignore_ascii_case(month))
            || words[1].len() != 4
            || !words[1].chars().all(|character| character.is_ascii_digit())
        {
            return None;
        }
        Some(candidate.clone())
    })
}

/// Parses the first table containing date, search, and AI-cost columns.
fn parse_daily_usage(document: &Html) -> Vec<DailyUsage> {
    let table_selector = Selector::parse("table").expect("static selector should parse");
    let row_selector = Selector::parse("tr").expect("static selector should parse");
    let cell_selector = Selector::parse("th, td").expect("static selector should parse");

    for table in document.select(&table_selector) {
        let rows = table
            .select(&row_selector)
            .map(|row| {
                row.select(&cell_selector)
                    .map(|cell| normalize_space(&cell.text().collect::<Vec<_>>().join(" ")))
                    .collect::<Vec<_>>()
            })
            .filter(|row| !row.is_empty())
            .collect::<Vec<_>>();

        let Some((header_index, date_index, searches_index, cost_index)) = rows
            .iter()
            .enumerate()
            .find_map(|(row_index, row)| {
                let date_index = row
                    .iter()
                    .position(|cell| cell.to_ascii_lowercase().contains("date"))?;
                let searches_index = row
                    .iter()
                    .position(|cell| cell.to_ascii_lowercase().contains("search"))?;
                let cost_index = row.iter().position(|cell| {
                    let lower = cell.to_ascii_lowercase();
                    lower.contains("ai cost") || lower == "cost" || lower.contains("cost (usd)")
                })?;
                Some((row_index, date_index, searches_index, cost_index))
            })
            .or_else(|| localized_usage_table_header(&rows))
        else {
            continue;
        };

        let required_index = date_index.max(searches_index).max(cost_index);
        let parsed = rows
            .iter()
            .skip(header_index + 1)
            .filter_map(|row| {
                if row.len() <= required_index {
                    return None;
                }
                let date = extract_iso_date(&row[date_index])?;
                let searches = parse_search_count(&row[searches_index])?;
                let ai_cost_usd = decimal_values(&row[cost_index]).into_iter().next()?;
                Some(DailyUsage {
                    date,
                    searches,
                    ai_cost_usd,
                })
            })
            .collect::<Vec<_>>();

        if !parsed.is_empty() {
            return parsed;
        }
    }

    Vec::new()
}

/// Locates the usage table's header when its titles are not in English.
///
/// Kagi always renders the usage table as three columns in the order date,
/// searches, AI cost; only the titles are translated. A three-column table
/// whose first row is a header and whose following rows start with an ISO
/// date is read in that order.
fn localized_usage_table_header(rows: &[Vec<String>]) -> Option<(usize, usize, usize, usize)> {
    let (header, data) = rows.split_first()?;
    if header.len() != 3
        || extract_iso_date(&header[0]).is_some()
        || data.is_empty()
        || !data
            .iter()
            .all(|row| row.len() == 3 && extract_iso_date(&row[0]).is_some())
    {
        return None;
    }
    Some((0, 0, 1, 2))
}

/// Parses a search count while ignoring locale-specific grouping separators.
fn parse_search_count(text: &str) -> Option<u64> {
    let digits = text
        .chars()
        .filter(char::is_ascii_digit)
        .collect::<String>();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

/// Extracts decimal values from free-form text.
fn decimal_values(text: &str) -> Vec<f64> {
    let mut values = Vec::new();
    let mut token = String::new();

    for character in text.chars().chain(std::iter::once(' ')) {
        if character.is_ascii_digit()
            || matches!(character, '.' | ',' | '\'' | '\u{00a0}' | '\u{202f}')
        {
            token.push(character);
            continue;
        }

        if let Some(value) = parse_decimal_token(&token) {
            values.push(value);
        }
        token.clear();
    }

    values
}

/// Parses one decimal token with comma, period, or grouped separators.
fn parse_decimal_token(token: &str) -> Option<f64> {
    let compact = token
        .chars()
        .filter(|character| character.is_ascii_digit() || matches!(character, '.' | ','))
        .collect::<String>();
    if compact.is_empty() || !compact.chars().any(|character| character.is_ascii_digit()) {
        return None;
    }

    let last_separator = compact
        .char_indices()
        .rev()
        .find(|(_, character)| matches!(character, '.' | ','));
    let normalized = if let Some((separator_index, separator)) = last_separator {
        let fractional_digits = compact[separator_index + separator.len_utf8()..]
            .chars()
            .filter(char::is_ascii_digit)
            .count();
        let has_prior_same_separator = compact[..separator_index]
            .chars()
            .any(|character| character == separator);
        let has_other_separator = compact
            .chars()
            .any(|character| matches!(character, '.' | ',') && character != separator);

        if (has_other_separator || !has_prior_same_separator)
            && (1..=3).contains(&fractional_digits)
        {
            compact
                .char_indices()
                .filter_map(|(index, character)| {
                    if character.is_ascii_digit() {
                        Some(character)
                    } else if index == separator_index {
                        Some('.')
                    } else {
                        None
                    }
                })
                .collect::<String>()
        } else {
            compact
                .chars()
                .filter(char::is_ascii_digit)
                .collect::<String>()
        }
    } else {
        compact
    };

    normalized.parse().ok()
}

/// Extracts the first `YYYY-MM-DD` date from text.
fn extract_iso_date(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    if bytes.len() < 10 {
        return None;
    }

    for start in 0..=bytes.len() - 10 {
        let candidate = &bytes[start..start + 10];
        if candidate[0..4].iter().all(u8::is_ascii_digit)
            && candidate[4] == b'-'
            && candidate[5..7].iter().all(u8::is_ascii_digit)
            && candidate[7] == b'-'
            && candidate[8..10].iter().all(u8::is_ascii_digit)
        {
            return Some(text[start..start + 10].to_string());
        }
    }

    None
}

/// Collapses all Unicode whitespace runs to single ASCII spaces.
fn normalize_space(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::{AiCostUsage, DailyUsage, format_pretty, parse_decimal_token, parse_usage_html};

    /// Returns representative localized billing HTML for parser tests.
    fn billing_fixture() -> &'static str {
        r#"
        <html>
          <body>
            <section class="plan">
              <span>Ultimate</span>
              <span>$25 (+tax) per month</span>
            </section>
            <section class="summary">
              <div>
                <span>Total AI cost this period (USD)</span>
                <strong>$0,00/25,00</strong>
              </div>
              <div>
                <span>Account balance</span>
                <strong>$5.00</strong>
              </div>
            </section>
            <p>Next renewal is <strong>2026-01-28</strong></p>
            <div class="usage-heading">December 2025</div>
            <table>
              <thead>
                <tr>
                  <th>Date (UTC)</th>
                  <th>Searches</th>
                  <th>AI Cost (USD)</th>
                </tr>
              </thead>
              <tbody>
                <tr><td>2025-12-29</td><td>2</td><td>0.000</td></tr>
                <tr><td>2025-12-28</td><td>1,234</td><td>1.125</td></tr>
              </tbody>
            </table>
          </body>
        </html>
        "#
    }

    /// Verifies summary fields and daily rows from representative billing HTML.
    #[test]
    fn parses_billing_summary_and_daily_usage() {
        let report = parse_usage_html(billing_fixture()).expect("fixture should parse");

        assert_eq!(report.plan.as_deref(), Some("Ultimate"));
        assert_eq!(
            report.ai_cost,
            Some(AiCostUsage {
                used_usd: 0.0,
                limit_usd: 25.0,
            })
        );
        assert_eq!(report.account_balance_usd, Some(5.0));
        assert_eq!(report.next_renewal.as_deref(), Some("2026-01-28"));
        assert_eq!(report.usage_period.as_deref(), Some("December 2025"));
        assert_eq!(
            report.daily_usage,
            vec![
                DailyUsage {
                    date: "2025-12-29".to_string(),
                    searches: 2,
                    ai_cost_usd: 0.0,
                },
                DailyUsage {
                    date: "2025-12-28".to_string(),
                    searches: 1234,
                    ai_cost_usd: 1.125,
                },
            ]
        );
    }

    /// Verifies daily columns are selected by header rather than position.
    #[test]
    fn maps_daily_columns_by_header_name() {
        let html = r#"
        <html><body>
          <div>Total AI cost this period (USD) $1.25 / $25.00</div>
          <table>
            <tr><th>Date</th><th>AI Tokens</th><th>AI Cost</th><th>Searches</th></tr>
            <tr><td>2026-08-21</td><td>42,000</td><td>0,125</td><td>17</td></tr>
          </table>
        </body></html>
        "#;

        let report = parse_usage_html(html).expect("alternate table should parse");
        assert_eq!(report.daily_usage.len(), 1);
        assert_eq!(report.daily_usage[0].searches, 17);
        assert!((report.daily_usage[0].ai_cost_usd - 0.125).abs() < f64::EPSILON);
    }

    /// Verifies decimal and grouping conventions used by localized billing pages.
    #[test]
    fn parses_common_decimal_conventions() {
        assert_eq!(parse_decimal_token("0,00"), Some(0.0));
        assert_eq!(parse_decimal_token("25.00"), Some(25.0));
        assert_eq!(parse_decimal_token("1.234,56"), Some(1234.56));
        assert_eq!(parse_decimal_token("1,234.56"), Some(1234.56));
        assert_eq!(parse_decimal_token("1,234,567"), Some(1_234_567.0));
        assert_eq!(parse_decimal_token("1.234.567"), Some(1_234_567.0));
    }

    /// Regression: Starter plans omit AI cost, and billing labels follow the
    /// account language.
    #[test]
    fn parses_localized_starter_plan_without_ai_cost() {
        let html = r#"
        <html><body>
          <span>Starter</span>
          <div class="billing_box_count_box">
            <div class="billing_box_count_title">Søk</div>
            <div class="billing_box_count_num">3/300</div>
          </div>
          <div class="billing_box_count_box">
            <div class="billing_box_count_title">Assistant-interaksjoner</div>
            <div class="billing_box_count_num"><span>8</span>/300</div>
          </div>
          <div class="billing_box_count_box">
            <div class="billing_box_count_title">Saldo</div>
            <div class="billing_box_count_num">$0.07</div>
          </div>
          <span>Neste fornyelse er <b>2026-09-19</b></span>
        </body></html>
        "#;

        let report = parse_usage_html(html).expect("localized Starter usage should parse");

        assert_eq!(report.ai_cost, None);
        assert_eq!(report.account_balance_usd, Some(0.07));
        assert_eq!(report.next_renewal.as_deref(), Some("2026-09-19"));
        assert!(report.daily_usage.is_empty());

        let json = serde_json::to_value(&report).expect("usage report should serialize");
        assert!(json["ai_cost"].is_null());
        assert!(!format_pretty(&report).contains("AI cost:"));
    }

    /// Keeps changed or unrelated HTML from looking like a valid empty report.
    #[test]
    fn rejects_pages_without_recognized_billing_details() {
        let error = parse_usage_html("<html><body>Billing Details</body></html>")
            .expect_err("unrecognized billing page should fail");

        assert!(error.to_string().contains("recognized usage details"));
    }

    /// Regression: the live billing page renders the newer `AI usage (USD)`
    /// box whose `$used` and `/limit` live in separate child elements, and its
    /// footer legitimately contains "Welcome to Kagi". Both must parse as a
    /// successful authenticated response instead of a logged-out rejection.
    #[test]
    fn parses_current_ai_usage_box_without_logged_out_false_positive() {
        // Mirrors the live page structure observed 2026-08-22.
        let html = r#"
        <html><body>
          <div class="billing_box">
            <div class="billing_box_body">
              <div class="billing_box_count_box">
                <div class="billing_box_count_title">AI usage (USD)</div>
                <div class="billing_box_count_num"><span>$12.76</span>/20.00</div>
              </div>
            </div>
          </div>
          <footer>Welcome to Kagi</footer>
        </body></html>
        "#;

        let report = parse_usage_html(html).expect("current layout should parse");
        let ai_cost = report.ai_cost.expect("AI cost should be present");
        assert_eq!(ai_cost.used_usd, 12.76);
        assert_eq!(ai_cost.limit_usd, 20.0);
        assert_eq!(report.plan, None);
        assert_eq!(report.account_balance_usd, None);
        assert_eq!(report.next_renewal, None);
        assert_eq!(report.usage_period, None);
        assert!(report.daily_usage.is_empty());
    }

    /// Regression: billing labels follow the account's interface language, so
    /// a non-English page must parse from its markup instead of failing with
    /// "did not contain recognized usage details".
    #[test]
    fn parses_non_english_billing_page_from_markup() {
        // Mirrors the live page structure observed 2026-11-30 with the
        // interface language set to Simplified Chinese.
        let html = r#"
        <html><body>
          <div class="billing_box">
            <div class="billing_box_header">
              <div class="billing_box_title pl-4">
                <span>Professional</span>
                <span class="plan-desc"> $10 (+tax) per month </span>
              </div>
            </div>
            <div class="billing_box_body">
              <div class="billing_box_count_box">
                <div class="billing_box_count_title"> AI使用情况（美元） </div>
                <div class="billing_box_count_num"> <span >$0.28</span>/10.00 </div>
              </div>
              <div class="billing_box_usage_resets">每个计费周期重置为零</div>
            </div>
            <div class="billing_box_footer">
              <div class="sec_1"><span> 下一次续费时间是 <b>2026-12-30</b> </span></div>
              <div class="sec_2 mr-4"><div> 该账户还没有付款行为。 </div></div>
            </div>
          </div>
        </body></html>
        "#;

        let report = parse_usage_html(html).expect("localized billing page should parse");

        assert_eq!(report.plan.as_deref(), Some("Professional"));
        assert_eq!(
            report.ai_cost,
            Some(AiCostUsage {
                used_usd: 0.28,
                limit_usd: 10.0,
            })
        );
        assert_eq!(report.account_balance_usd, None);
        assert_eq!(report.next_renewal.as_deref(), Some("2026-12-30"));
    }

    /// Verifies a usage table with translated column titles is read in Kagi's
    /// fixed date, searches, AI cost order.
    #[test]
    fn parses_usage_table_with_translated_headers() {
        let html = r#"
        <html><body>
          <table>
            <thead>
              <tr><th>日期（UTC）</th><th>搜索次数</th><th>人工智能成本（美元）</th></tr>
            </thead>
            <tbody>
              <tr><td>2026-11-30</td><td>131</td><td>0.284</td></tr>
              <tr><td>2026-11-29</td><td>1,204</td><td>0.000</td></tr>
            </tbody>
          </table>
        </body></html>
        "#;

        let report = parse_usage_html(html).expect("translated table should parse");

        assert_eq!(
            report.daily_usage,
            vec![
                DailyUsage {
                    date: "2026-11-30".to_string(),
                    searches: 131,
                    ai_cost_usd: 0.284,
                },
                DailyUsage {
                    date: "2026-11-29".to_string(),
                    searches: 1204,
                    ai_cost_usd: 0.0,
                },
            ]
        );
    }

    /// The fixed-order fallback is only safe when every data row really starts
    /// with an ISO date. A table carrying a trailing total row must be skipped
    /// rather than read as another day of usage.
    #[test]
    fn localized_table_fallback_requires_all_rows_to_start_with_a_date() {
        let html = r#"
        <html><body>
          <table>
            <thead>
              <tr><th>日期（UTC）</th><th>搜索次数</th><th>人工智能成本（美元）</th></tr>
            </thead>
            <tbody>
              <tr><td>2026-11-30</td><td>131</td><td>0.284</td></tr>
              <tr><td>合计</td><td>131</td><td>0.284</td></tr>
            </tbody>
          </table>
          <div class="billing_box_footer">
            <div class="sec_1"><span> 下一次续费时间是 <b>2026-12-30</b> </span></div>
          </div>
        </body></html>
        "#;

        let report = parse_usage_html(html).expect("page should still parse");

        assert!(
            report.daily_usage.is_empty(),
            "a table with a non-date row must not be read in fixed column order, got {:?}",
            report.daily_usage
        );
    }

    /// The markup fallback must not read Starter search counts or a bare
    /// balance as AI cost.
    #[test]
    fn markup_fallback_ignores_non_currency_count_boxes() {
        let html = r#"
        <html><body>
          <div class="billing_box_count_box">
            <div class="billing_box_count_title">検索</div>
            <div class="billing_box_count_num">3/300</div>
          </div>
          <div class="billing_box_count_box">
            <div class="billing_box_count_title">残高</div>
            <div class="billing_box_count_num">$0.07</div>
          </div>
          <div class="billing_box_footer"><div class="sec_1"><span>次回更新 <b>2026-09-19</b></span></div></div>
        </body></html>
        "#;

        let report = parse_usage_html(html).expect("renewal alone should parse");

        // The bare-currency box is the balance, not the AI cost: the AI cost
        // box is the one carrying `$used/limit`.
        assert_eq!(report.ai_cost, None);
        assert_eq!(report.account_balance_usd, Some(0.07));
        assert_eq!(report.next_renewal.as_deref(), Some("2026-09-19"));
    }

    /// Regression: a Starter account whose balance is only visible in the
    /// localized page's markup must still report it. Previously the localized
    /// fallback parsed the page without the balance, silently dropping a value
    /// that is on screen.
    #[test]
    fn markup_fallback_reports_localized_balance() {
        let html = r#"
        <html><body>
          <div class="billing_box">
            <div class="billing_box_body">
              <div class="billing_box_count_box">
                <div class="billing_box_count_title"> 搜索 </div>
                <div class="billing_box_count_num">3/300</div>
              </div>
              <div class="billing_box_count_box">
                <div class="billing_box_count_title"> 账户余额 </div>
                <div class="billing_box_count_num">$0.07</div>
              </div>
            </div>
            <div class="billing_box_footer">
              <div class="sec_1"><span> 下一次续费时间是 <b>2026-12-30</b> </span></div>
            </div>
          </div>
        </body></html>
        "#;

        let report = parse_usage_html(html).expect("localized Starter page should parse");

        assert_eq!(report.ai_cost, None);
        assert_eq!(report.account_balance_usd, Some(0.07));
        assert_eq!(report.next_renewal.as_deref(), Some("2026-12-30"));
    }

    /// Guards the shared AND-based logged-out detector: pages carrying any
    /// single marker (e.g. footer text) must not be treated as logged out.
    #[test]
    fn logged_out_detection_requires_all_markers() {
        use crate::api::looks_like_logged_out_page;

        let partial = "<html><body>Welcome to Kagi</body></html>";
        assert!(!looks_like_logged_out_page(partial));

        let logged_out = "<html><head><title>Kagi Search - A Premium Search Engine</title></head>\
             <body>Welcome to Kagi, the paid search engine that gives power back to the user</body></html>";
        assert!(looks_like_logged_out_page(logged_out));
    }

    /// Verifies terminal output includes the key summary and usage fields.
    #[test]
    fn formats_pretty_output() {
        let report = parse_usage_html(billing_fixture()).expect("fixture should parse");
        let output = format_pretty(&report);
        assert!(output.contains("Plan: Ultimate"));
        assert!(output.contains("AI cost: $0.00 / $25.00"));
        assert!(output.contains("2025-12-29"));
    }
}
