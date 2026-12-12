//! Kagi search API client.
//!
//! Provides the [`search`] function for querying the Kagi HTML search endpoint
//! and parsing results into structured [`SearchResponse`] values. Supports
//! pagination, lenses, region selection, and time filtering.

use reqwest::{Client, StatusCode, header};
use serde::{Deserialize, Serialize};
use tracing::debug;

use crate::error::KagiError;
use crate::http::{self, map_transport_error};
use crate::parser::{parse_news_search_results, parse_search_results};
use crate::types::{NewsSearchResponse, SearchResponse, SearchResult};

const KAGI_SEARCH_PATH: &str = "/html/search";
const KAGI_NEWS_SEARCH_PATH: &str = "/news";
const KAGI_API_SEARCH_PATH: &str = "/api/v1/search";
const DEBUG_BODY_PREVIEW_LIMIT: usize = 256;
const UNAUTHENTICATED_MARKERS: [&str; 3] = [
    "<title>Kagi Search - A Premium Search Engine</title>",
    "Welcome to Kagi",
    "paid search engine that gives power back to the user",
];

#[derive(Debug, Clone, Serialize)]
/// Parameters for a Kagi search API request.
pub struct SearchRequest {
    pub query: String,
    pub page: std::num::NonZeroU32,
    pub lens: Option<String>,
    pub region: Option<String>,
    pub time_filter: Option<String>,
    pub from_date: Option<String>,
    pub to_date: Option<String>,
    pub limit: Option<usize>,
    pub order: Option<String>,
    pub verbatim: Option<bool>,
    pub personalized: Option<bool>,
}

impl SearchRequest {
    /// Creates a new `SearchRequest` with the given query and no filters.
    ///
    /// # Arguments
    /// * `query` - The search query string.
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            page: std::num::NonZeroU32::MIN,
            lens: None,
            region: None,
            time_filter: None,
            from_date: None,
            to_date: None,
            limit: None,
            order: None,
            verbatim: None,
            personalized: None,
        }
    }

    /// Sets the lens filter for this search request.
    ///
    /// # Arguments
    /// * `lens` - The numeric lens index as a string.
    pub fn with_lens(mut self, lens: impl Into<String>) -> Self {
        self.lens = Some(lens.into());
        self
    }

    /// Sets the region filter for this search request.
    ///
    /// # Arguments
    /// * `region` - A Kagi region code (e.g. `"us"`, `"gb"`).
    pub fn with_region(mut self, region: impl Into<String>) -> Self {
        self.region = Some(region.into());
        self
    }

    /// Sets the time filter for this search request.
    ///
    /// # Arguments
    /// * `time_filter` - A time window value (e.g. `"day"`, `"week"`).
    pub fn with_time_filter(mut self, time_filter: impl Into<String>) -> Self {
        self.time_filter = Some(time_filter.into());
        self
    }

    /// Sets the from-date filter for this search request.
    ///
    /// # Arguments
    /// * `from_date` - Start date in `YYYY-MM-DD` format.
    pub fn with_from_date(mut self, from_date: impl Into<String>) -> Self {
        self.from_date = Some(from_date.into());
        self
    }

    /// Sets the to-date filter for this search request.
    ///
    /// # Arguments
    /// * `to_date` - End date in `YYYY-MM-DD` format.
    pub fn with_to_date(mut self, to_date: impl Into<String>) -> Self {
        self.to_date = Some(to_date.into());
        self
    }

    /// Sets the maximum number of results to request from the V1 Search API.
    ///
    /// The subscriber web-product path still applies this limit locally after
    /// parsing because its HTML endpoint does not expose the same JSON field.
    pub const fn with_limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Sets the sort order for this search request.
    ///
    /// # Arguments
    /// * `order` - The sort order value.
    pub fn with_order(mut self, order: impl Into<String>) -> Self {
        self.order = Some(order.into());
        self
    }

    /// Sets verbatim mode for this search request.
    ///
    /// # Arguments
    /// * `verbatim` - Whether to enable verbatim search.
    pub const fn with_verbatim(mut self, verbatim: bool) -> Self {
        self.verbatim = Some(verbatim);
        self
    }

    /// Sets the personalization flag for this search request.
    ///
    /// # Arguments
    /// * `personalized` - Whether to enable personalized search.
    pub const fn with_personalized(mut self, personalized: bool) -> Self {
        self.personalized = Some(personalized);
        self
    }

    /// Returns `true` if this request requires session-token authentication.
    ///
    /// Region and absolute date filters are part of the current `/api/v1/search`
    /// request schema, so they do not force the legacy HTML/session path.
    pub fn requires_session_auth(&self) -> bool {
        self.page.get() > 1
            || self.lens.is_some()
            || self.time_filter.is_some()
            || self.order.is_some()
            || self.verbatim.unwrap_or(false)
            || self.personalized.is_some()
    }

    /// Validates the search request parameters.
    ///
    /// Checks that the query is non-empty, optional fields are properly formatted,
    /// dates are valid ISO format, and conflicting options are not combined.
    ///
    /// # Errors
    /// Returns `KagiError::Config` with a descriptive message if validation fails.
    pub fn validate(&self) -> Result<(), KagiError> {
        if self.query.trim().is_empty() {
            return Err(KagiError::Config(
                "search query cannot be empty".to_string(),
            ));
        }

        let lens = trimmed_optional(self.lens.as_deref());
        if self.lens.is_some() && lens.is_none() {
            return Err(KagiError::Config(
                "search --lens cannot be empty".to_string(),
            ));
        }
        if let Some(lens) = lens {
            validate_lens_value(lens)?;
        }

        let region = trimmed_optional(self.region.as_deref());
        if self.region.is_some() && region.is_none() {
            return Err(KagiError::Config(
                "search --region cannot be empty".to_string(),
            ));
        }

        let time_filter = trimmed_optional(self.time_filter.as_deref());
        if self.time_filter.is_some() && time_filter.is_none() {
            return Err(KagiError::Config(
                "search --time cannot be empty".to_string(),
            ));
        }

        let order = trimmed_optional(self.order.as_deref());
        if self.order.is_some() && order.is_none() {
            return Err(KagiError::Config(
                "search --order cannot be empty".to_string(),
            ));
        }

        let from_date = trimmed_optional(self.from_date.as_deref());
        if self.from_date.is_some() && from_date.is_none() {
            return Err(KagiError::Config(
                "search --from-date cannot be empty".to_string(),
            ));
        }

        let to_date = trimmed_optional(self.to_date.as_deref());
        if self.to_date.is_some() && to_date.is_none() {
            return Err(KagiError::Config(
                "search --to-date cannot be empty".to_string(),
            ));
        }

        if time_filter.is_some() && (from_date.is_some() || to_date.is_some()) {
            return Err(KagiError::Config(
                "search was not started because --time cannot be combined with --from-date or --to-date. Use either a relative time window or explicit dates".to_string(),
            ));
        }

        if let Some(date) = from_date {
            validate_iso_date("search --from-date", date)?;
        }
        if let Some(date) = to_date {
            validate_iso_date("search --to-date", date)?;
        }
        if let (Some(from_date), Some(to_date)) = (from_date, to_date)
            && from_date > to_date
        {
            return Err(KagiError::Config(
                "search was not started because --from-date cannot be after --to-date. Move the start date before the end date".to_string(),
            ));
        }
        if let Some(limit) = self.limit
            && !(1..=1024).contains(&limit)
        {
            return Err(KagiError::Config(
                "search was not started because --limit must be between 1 and 1024".to_string(),
            ));
        }

        Ok(())
    }
}

/// Validates that a lens value is a numeric index.
///
/// # Arguments
/// * `lens` - The lens value to validate.
///
/// # Errors
/// Returns `KagiError::Config` if the value is not a valid numeric index.
pub fn validate_lens_value(lens: &str) -> Result<(), KagiError> {
    if lens.parse::<u32>().is_err() {
        return Err(KagiError::Config(format!(
            "lens '{lens}' must be a numeric index (e.g., '0', '1', '2'). \
             Visit https://kagi.com/settings/lenses to see your enabled lenses, \
             then use the index from the 'l=' parameter in your browser URL."
        )));
    }

    Ok(())
}

/// Executes a search request using session-token authentication and returns the raw HTML response.
///
/// # Arguments
/// * `request` - The search request with query and filters.
/// * `token` - The Kagi session token.
///
/// # Returns
/// The raw HTML response body from Kagi search.
///
/// # Errors
/// Returns `KagiError::Auth` if the token is missing or expired,
/// `KagiError::Network` for transport or server errors.
pub async fn search_with_lens(request: &SearchRequest, token: &str) -> Result<String, KagiError> {
    if token.trim().is_empty() {
        return Err(KagiError::Auth(
            "missing Kagi session token (expected KAGI_SESSION_TOKEN)".to_string(),
        ));
    }

    let client = build_client()?;
    let query_params = build_search_query_params(request)?;

    let response = client
        .get(http::kagi_url(KAGI_SEARCH_PATH))
        .query(&query_params)
        .header(header::COOKIE, format!("kagi_session={token}"))
        .send()
        .await
        .map_err(map_transport_error)?;

    match response.status() {
        StatusCode::OK => {
            let body = response.text().await.map_err(|error| {
                KagiError::Network(format!("failed to read response body: {error}"))
            })?;

            if looks_unauthenticated(&body) {
                return Err(KagiError::Auth(
                    "invalid or expired Kagi session token".to_string(),
                ));
            }

            Ok(body)
        }
        status @ (StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) => {
            let body = http::read_error_body(response, "search").await;
            Err(KagiError::Auth(format!(
                "invalid or expired Kagi session token for search: HTTP {status}{}",
                http::error_body_suffix(&body)
            )))
        }
        status if status.is_server_error() => {
            let body = http::read_error_body(response, "search").await;
            Err(KagiError::Network(format!(
                "Kagi search server error: HTTP {status}{}",
                http::error_body_suffix(&body)
            )))
        }
        status => {
            let body = http::read_error_body(response, "search").await;
            Err(KagiError::Network(format!(
                "unexpected Kagi search response status: HTTP {status}{}",
                http::error_body_suffix(&body)
            )))
        }
    }
}

/// Executes a search request using API-key authentication via the V1 Kagi Search API.
///
/// # Arguments
/// * `request` - The search request. Must not require session-only features (lens, filters).
/// * `token` - The Kagi API key.
///
/// # Returns
/// A `SearchResponse` with parsed search results.
///
/// # Errors
/// Returns `KagiError::Auth` if the token is missing or rejected,
/// `KagiError::Config` if the request requires session-only features,
/// `KagiError::Network` for transport or server errors,
/// `KagiError::Parse` if the API response cannot be deserialized.
pub async fn execute_api_search(
    request: &SearchRequest,
    token: &str,
) -> Result<SearchResponse, KagiError> {
    if token.trim().is_empty() {
        return Err(KagiError::Auth(
            "missing Kagi API key (expected KAGI_API_KEY)".to_string(),
        ));
    }

    request.validate()?;

    if request.requires_session_auth() {
        return Err(KagiError::Config(api_session_requirement_message(request)));
    }

    let client = build_client()?;
    let response = client
        .post(http::kagi_url(KAGI_API_SEARCH_PATH))
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .json(&ApiSearchRequest::from_search_request(request))
        .send()
        .await
        .map_err(map_transport_error)?;

    match response.status() {
        StatusCode::OK => {
            let body = response.text().await.map_err(|error| {
                KagiError::Network(format!("failed to read response body: {error}"))
            })?;
            let api_response: ApiSearchResponse = serde_json::from_str(&body).map_err(|error| {
                debug!(
                    body_len = body.len(),
                    body_preview = %debug_body_preview(&body),
                    error = %error,
                    "failed to parse Kagi Search API response body"
                );
                KagiError::Parse(format!("failed to parse Kagi API response: {error}"))
            })?;
            Ok(api_response.into_search_response())
        }
        status if status.is_client_error() => {
            let body = http::read_error_body(response, "search api").await;
            Err(KagiError::Auth(format!(
                "Kagi Search API request rejected: HTTP {status}{}",
                format_api_error_suffix(&body)
            )))
        }
        status if status.is_server_error() => {
            let body = http::read_error_body(response, "search api").await;
            Err(KagiError::Network(format!(
                "Kagi API server error: HTTP {status}{}",
                format_api_error_suffix(&body)
            )))
        }
        status => {
            let body = http::read_error_body(response, "search api").await;
            Err(KagiError::Network(format!(
                "unexpected Kagi API response status: HTTP {status}{}",
                format_api_error_suffix(&body)
            )))
        }
    }
}

/// Executes a search request using session-token authentication and returns parsed results.
///
/// # Arguments
/// * `request` - The search request with query and optional filters.
/// * `token` - The Kagi session token.
///
/// # Returns
/// A `SearchResponse` with parsed search results.
///
/// # Errors
/// Delegates to `search_with_lens` and `parse_search_results`.
pub async fn execute_search(
    request: &SearchRequest,
    token: &str,
) -> Result<SearchResponse, KagiError> {
    let html = search_with_lens(request, token).await?;
    let data = parse_search_results(&html)?;
    Ok(SearchResponse {
        data,
        related_searches: Vec::new(),
    })
}

/// Freshness window for News-tab search.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum NewsFreshness {
    Day,
    Week,
    Month,
}

impl NewsFreshness {
    fn as_str(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::Week => "week",
            Self::Month => "month",
        }
    }
}

/// Sort order for News-tab search.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum NewsSearchOrder {
    Default,
    Recency,
    Website,
}

impl NewsSearchOrder {
    fn as_str(self) -> &'static str {
        match self {
            Self::Default => "1",
            Self::Recency => "2",
            Self::Website => "3",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
/// Parameters for a News-tab search request (kagi.com/news).
pub struct NewsSearchRequest {
    pub query: String,
    pub region: Option<String>,
    pub freshness: Option<NewsFreshness>,
    pub order: Option<NewsSearchOrder>,
    pub dir_desc: bool,
    pub limit: Option<usize>,
}

impl NewsSearchRequest {
    fn validate(&self) -> Result<(), KagiError> {
        if self.query.trim().is_empty() {
            return Err(KagiError::Config(
                "search query cannot be empty".to_string(),
            ));
        }
        if let Some(region) = self.region.as_deref()
            && region.trim().is_empty()
        {
            return Err(KagiError::Config(
                "search --region cannot be empty".to_string(),
            ));
        }
        Ok(())
    }
}

/// Executes a News-tab search request via session-token auth and returns parsed clusters.
///
/// # Errors
/// Returns `KagiError::Auth` for missing or rejected session token, `KagiError::Network`
/// for transport/server errors, `KagiError::Parse` for invalid response markup.
pub async fn execute_news_search(
    request: &NewsSearchRequest,
    token: &str,
) -> Result<NewsSearchResponse, KagiError> {
    if token.trim().is_empty() {
        return Err(KagiError::Auth(
            "missing Kagi session token (expected KAGI_SESSION_TOKEN)".to_string(),
        ));
    }

    request.validate()?;

    let client = build_client()?;
    let query_params = build_news_search_query_params(request);

    let response = client
        .get(http::kagi_url(KAGI_NEWS_SEARCH_PATH))
        .query(&query_params)
        .header(header::COOKIE, format!("kagi_session={token}"))
        .send()
        .await
        .map_err(map_transport_error)?;

    let body = match response.status() {
        StatusCode::OK => response.text().await.map_err(|error| {
            KagiError::Network(format!("failed to read response body: {error}"))
        })?,
        status @ (StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) => {
            let body = http::read_error_body(response, "news search").await;
            return Err(KagiError::Auth(format!(
                "invalid or expired Kagi session token for news search: HTTP {status}{}",
                http::error_body_suffix(&body)
            )));
        }
        status if status.is_server_error() => {
            let body = http::read_error_body(response, "news search").await;
            return Err(KagiError::Network(format!(
                "Kagi news search server error: HTTP {status}{}",
                http::error_body_suffix(&body)
            )));
        }
        status => {
            let body = http::read_error_body(response, "news search").await;
            return Err(KagiError::Network(format!(
                "unexpected Kagi news search response status: HTTP {status}{}",
                http::error_body_suffix(&body)
            )));
        }
    };

    if looks_unauthenticated(&body) {
        return Err(KagiError::Auth(
            "invalid or expired Kagi session token".to_string(),
        ));
    }

    let mut clusters = parse_news_search_results(&body)?;

    if let Some(limit) = request.limit {
        let mut remaining = limit;
        clusters.retain_mut(|cluster| {
            if remaining == 0 {
                return false;
            }
            if cluster.items.len() > remaining {
                cluster.items.truncate(remaining);
            }
            remaining -= cluster.items.len();
            !cluster.items.is_empty()
        });
    }

    Ok(NewsSearchResponse {
        query: request.query.trim().to_string(),
        clusters,
    })
}

fn build_news_search_query_params(request: &NewsSearchRequest) -> Vec<(&'static str, String)> {
    let mut params = vec![("q", request.query.trim().to_string())];
    if let Some(region) = trimmed_optional(request.region.as_deref()) {
        params.push(("r", region.to_string()));
    }
    if let Some(freshness) = request.freshness {
        params.push(("freshness", freshness.as_str().to_string()));
    }
    if let Some(order) = request.order {
        params.push(("order", order.as_str().to_string()));
    }
    if request.dir_desc {
        params.push(("dir", "desc".to_string()));
    }
    params
}

fn debug_body_preview(body: &str) -> &str {
    match body.char_indices().nth(DEBUG_BODY_PREVIEW_LIMIT) {
        Some((idx, _)) => &body[..idx],
        None => body,
    }
}

fn build_search_query_params(
    request: &SearchRequest,
) -> Result<Vec<(&'static str, String)>, KagiError> {
    request.validate()?;

    let mut query_params = vec![("q", request.query.trim().to_string())];

    if request.page.get() > 1 {
        query_params.push(("p", "1".into()));
        query_params.push(("piece", request.page.to_string()));
    }
    if let Some(lens) = trimmed_optional(request.lens.as_deref()) {
        query_params.push(("l", lens.to_string()));
    }
    if let Some(region) = trimmed_optional(request.region.as_deref()) {
        query_params.push(("r", region.to_string()));
    }
    if let Some(time_filter) = trimmed_optional(request.time_filter.as_deref()) {
        query_params.push(("dr", time_filter.to_string()));
    }
    if let Some(from_date) = trimmed_optional(request.from_date.as_deref()) {
        query_params.push(("from_date", from_date.to_string()));
    }
    if let Some(to_date) = trimmed_optional(request.to_date.as_deref()) {
        query_params.push(("to_date", to_date.to_string()));
    }
    if let Some(order) = trimmed_optional(request.order.as_deref())
        && !order.is_empty()
    {
        query_params.push(("order", order.to_string()));
    }
    if request.verbatim == Some(true) {
        query_params.push(("verbatim", "1".to_string()));
    }
    if let Some(personalized) = request.personalized {
        query_params.push((
            "personalized",
            if personalized { "1" } else { "0" }.to_string(),
        ));
    }

    Ok(query_params)
}

fn trimmed_optional(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn validate_iso_date(label: &str, date: &str) -> Result<(), KagiError> {
    if !is_valid_iso_date(date) {
        return Err(KagiError::Config(format!(
            "{label} must use YYYY-MM-DD format"
        )));
    }

    Ok(())
}

fn is_valid_iso_date(date: &str) -> bool {
    if date.len() != 10 {
        return false;
    }

    let bytes = date.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }

    let year = match date[0..4].parse::<u32>() {
        Ok(year) => year,
        Err(_) => return false,
    };
    let month = match date[5..7].parse::<u32>() {
        Ok(month) => month,
        Err(_) => return false,
    };
    let day = match date[8..10].parse::<u32>() {
        Ok(day) => day,
        Err(_) => return false,
    };

    if month == 0 || month > 12 || day == 0 {
        return false;
    }

    day <= days_in_month(year, month)
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

const fn is_leap_year(year: u32) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

fn api_session_requirement_message(request: &SearchRequest) -> String {
    if request.lens.is_some() {
        "lens search requires KAGI_SESSION_TOKEN. Numeric lens indices are only available through subscriber web auth"
            .to_string()
    } else {
        "this search option requires KAGI_SESSION_TOKEN. The Kagi API search path does not support this web-product option"
            .to_string()
    }
}

fn looks_unauthenticated(body: &str) -> bool {
    UNAUTHENTICATED_MARKERS
        .iter()
        .all(|marker| body.contains(marker))
}

fn build_client() -> Result<Client, KagiError> {
    http::client_20s()
}

#[derive(Debug, Serialize)]
struct ApiSearchRequest<'a> {
    query: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    limit: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    filters: Option<ApiSearchFilters<'a>>,
}

impl<'a> ApiSearchRequest<'a> {
    fn from_search_request(request: &'a SearchRequest) -> Self {
        Self {
            query: request.query.trim(),
            limit: request.limit,
            filters: ApiSearchFilters::from_search_request(request),
        }
    }
}

#[derive(Debug, Serialize)]
struct ApiSearchFilters<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    region: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    after: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    before: Option<&'a str>,
}

impl<'a> ApiSearchFilters<'a> {
    fn from_search_request(request: &'a SearchRequest) -> Option<Self> {
        let filters = Self {
            region: trimmed_optional(request.region.as_deref()),
            after: trimmed_optional(request.from_date.as_deref()),
            before: trimmed_optional(request.to_date.as_deref()),
        };

        if filters.region.is_none() && filters.after.is_none() && filters.before.is_none() {
            None
        } else {
            Some(filters)
        }
    }
}

#[derive(Debug, Deserialize)]
struct ApiSearchResponse {
    data: Option<ApiSearchData>,
    #[serde(default)]
    related_searches: Vec<serde_json::Value>,
}

impl ApiSearchResponse {
    fn into_search_response(self) -> SearchResponse {
        let related_searches = self
            .data
            .as_ref()
            .and_then(|data| data.related_searches.clone())
            .filter(|items| !items.is_empty())
            .unwrap_or(self.related_searches);

        let data = self
            .data
            .and_then(|data| data.search)
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(index, result)| result.into_search_result(index as u32 + 1))
            .collect();

        SearchResponse {
            data,
            related_searches,
        }
    }
}

#[derive(Debug, Deserialize)]
struct ApiSearchData {
    search: Option<Vec<ApiSearchResult>>,
    #[serde(default)]
    related_searches: Option<Vec<serde_json::Value>>,
}

#[derive(Debug, Deserialize)]
struct ApiSearchResult {
    url: String,
    title: String,
    #[serde(default)]
    snippet: Option<String>,
    #[serde(default)]
    time: Option<String>,
}

impl ApiSearchResult {
    fn into_search_result(self, rank: u32) -> SearchResult {
        SearchResult {
            t: 0,
            rank: Some(rank),
            url: self.url,
            title: self.title,
            snippet: self.snippet.unwrap_or_default(),
            published: self.time,
        }
    }
}

#[derive(Debug, Deserialize)]
struct ApiErrorBody {
    error: Option<Vec<ApiErrorItem>>,
}

#[derive(Debug, Deserialize)]
struct ApiErrorItem {
    msg: String,
}

fn format_api_error_suffix(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let parsed_error = serde_json::from_str::<ApiErrorBody>(trimmed)
        .ok()
        .and_then(|payload| payload.error)
        .and_then(|errors| errors.into_iter().next())
        .map(|error| error.msg);

    match parsed_error {
        Some(message) => format!("; {message}"),
        None => format!("; {trimmed}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_request_builder_creates_base_request() {
        let request = SearchRequest::new("rust lang");
        assert_eq!(request.query, "rust lang");
        assert!(request.lens.is_none());
        assert!(!request.requires_session_auth());
    }

    #[test]
    fn search_request_with_lens_adds_lens() {
        let request = SearchRequest::new("rust lang").with_lens("2");
        assert_eq!(request.query, "rust lang");
        assert_eq!(request.lens, Some("2".to_string()));
        assert!(request.requires_session_auth());
    }

    #[test]
    fn later_pages_use_subscriber_pagination() {
        let mut request = SearchRequest::new("rust");
        assert_eq!(
            build_search_query_params(&request).unwrap(),
            [("q", "rust".into())]
        );
        request.page = std::num::NonZeroU32::new(3).unwrap();
        assert!(request.requires_session_auth());
        assert_eq!(
            build_search_query_params(&request).unwrap(),
            [
                ("q", "rust".into()),
                ("p", "1".into()),
                ("piece", "3".into())
            ]
        );
    }

    #[test]
    fn search_request_with_session_only_filters_requires_session_auth() {
        let request = SearchRequest::new("rust lang")
            .with_region("us")
            .with_time_filter("2")
            .with_order("4")
            .with_verbatim(true)
            .with_personalized(false);

        assert!(request.requires_session_auth());
    }

    #[test]
    fn search_request_with_v1_filters_does_not_require_session_auth() {
        let request = SearchRequest::new("rust lang")
            .with_region("us")
            .with_from_date("2026-01-01")
            .with_to_date("2026-02-01")
            .with_limit(10);

        assert!(!request.requires_session_auth());
    }

    #[test]
    fn validate_lens_value_rejects_non_numeric_indices() {
        let error = validate_lens_value("forums").expect_err("non-numeric lens should fail");
        assert!(matches!(error, KagiError::Config(_)));
    }

    #[test]
    fn reject_time_filter_with_date_range() {
        let error = SearchRequest::new("rust")
            .with_time_filter("2")
            .with_from_date("2026-03-01")
            .validate()
            .expect_err("time filter and custom date range should conflict");

        assert!(matches!(error, KagiError::Config(_)));
        assert!(error.to_string().contains("--time"));
    }

    #[test]
    fn rejects_invalid_from_date_format() {
        let error = SearchRequest::new("rust")
            .with_from_date("2026-2-1")
            .validate()
            .expect_err("invalid date should fail");

        assert!(matches!(error, KagiError::Config(_)));
        assert!(error.to_string().contains("YYYY-MM-DD"));
    }

    #[test]
    fn rejects_nonexistent_iso_dates() {
        let error = SearchRequest::new("rust")
            .with_to_date("2026-02-30")
            .validate()
            .expect_err("nonexistent date should fail");

        assert!(matches!(error, KagiError::Config(_)));
    }

    #[test]
    fn rejects_inverted_date_range() {
        let error = SearchRequest::new("rust")
            .with_from_date("2026-03-02")
            .with_to_date("2026-03-01")
            .validate()
            .expect_err("inverted date range should fail");

        assert!(matches!(error, KagiError::Config(_)));
        assert!(error.to_string().contains("cannot be after"));
    }

    #[test]
    fn builds_query_params_for_search_filters() {
        let request = SearchRequest::new("rust lang")
            .with_lens("2")
            .with_region("us")
            .with_order("4")
            .with_from_date("2026-03-01")
            .with_to_date("2026-03-02")
            .with_verbatim(true)
            .with_personalized(false);

        let params = build_search_query_params(&request).expect("query params should build");

        assert!(params.contains(&("q", "rust lang".to_string())));
        assert!(params.contains(&("l", "2".to_string())));
        assert!(params.contains(&("r", "us".to_string())));
        assert!(params.contains(&("order", "4".to_string())));
        assert!(params.contains(&("from_date", "2026-03-01".to_string())));
        assert!(params.contains(&("to_date", "2026-03-02".to_string())));
        assert!(params.contains(&("verbatim", "1".to_string())));
        assert!(params.contains(&("personalized", "0".to_string())));
    }

    #[tokio::test]
    async fn execute_search_rejects_non_numeric_lens() {
        let request = SearchRequest::new("rust lang").with_lens("forums");
        let result = execute_search(&request, "dummy-token").await;

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(matches!(err, KagiError::Config(_)));
        assert!(err.to_string().contains("must be a numeric index"));
    }

    #[tokio::test]
    async fn execute_search_accepts_numeric_lens() {
        let request = SearchRequest::new("test").with_lens("2");
        let result = execute_search(&request, "").await;

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(matches!(err, KagiError::Auth(_)));
    }

    #[tokio::test]
    async fn execute_search_without_filters_attempts_transport() {
        let request = SearchRequest::new("test query");
        let result = execute_search(&request, "").await;

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(matches!(err, KagiError::Auth(_)));
    }

    #[tokio::test]
    async fn execute_api_search_requires_token() {
        let request = SearchRequest::new("test query");
        let result = execute_api_search(&request, "").await;

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(matches!(err, KagiError::Auth(_)));
        assert!(err.to_string().contains("KAGI_API_KEY"));
    }

    #[tokio::test]
    async fn execute_api_search_rejects_lens_requests() {
        let request = SearchRequest::new("test query").with_lens("2");
        let result = execute_api_search(&request, "api-token").await;

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(matches!(err, KagiError::Config(_)));
        assert!(err.to_string().contains("requires KAGI_SESSION_TOKEN"));
    }

    #[tokio::test]
    async fn execute_api_search_rejects_session_only_options() {
        let request = SearchRequest::new("test query").with_time_filter("1");
        let result = execute_api_search(&request, "api-token").await;

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(matches!(err, KagiError::Config(_)));
        assert!(err.to_string().contains("requires KAGI_SESSION_TOKEN"));
    }

    #[test]
    fn api_search_request_serializes_v1_filters() {
        let request = SearchRequest::new("test query")
            .with_region("us")
            .with_from_date("2026-01-01")
            .with_to_date("2026-02-01")
            .with_limit(10);

        let body = serde_json::to_value(ApiSearchRequest::from_search_request(&request))
            .expect("api request serializes");

        assert_eq!(
            body,
            serde_json::json!({
                "query": "test query",
                "limit": 10,
                "filters": {
                    "region": "us",
                    "after": "2026-01-01",
                    "before": "2026-02-01"
                }
            })
        );
    }

    #[test]
    fn parses_api_response_shape_into_search_response() {
        let raw = r#"{
            "meta": { "trace": "abc", "node": "us", "ms": 10 },
            "data": {
                "search": [
                    {
                        "url": "https://example.com",
                        "title": "Example",
                        "snippet": "Example snippet"
                    }
                ],
                "related_searches": [
                    { "query": "example docs", "score": 0.97 }
                ]
            }
        }"#;

        let parsed: ApiSearchResponse = serde_json::from_str(raw).expect("api response parses");
        let response = parsed.into_search_response();
        assert_eq!(response.data.len(), 1);
        assert_eq!(response.data[0].title, "Example");
        assert_eq!(response.related_searches[0]["query"], "example docs");
    }

    #[test]
    fn news_query_params_include_freshness_order_and_region() {
        let request = NewsSearchRequest {
            query: "iran".to_string(),
            region: Some("us".to_string()),
            freshness: Some(NewsFreshness::Day),
            order: Some(NewsSearchOrder::Recency),
            dir_desc: true,
            limit: None,
        };

        let params = build_news_search_query_params(&request);

        assert!(params.contains(&("q", "iran".to_string())));
        assert!(params.contains(&("r", "us".to_string())));
        assert!(params.contains(&("freshness", "day".to_string())));
        assert!(params.contains(&("order", "2".to_string())));
        assert!(params.contains(&("dir", "desc".to_string())));
    }

    #[tokio::test]
    async fn execute_news_search_requires_session_token() {
        let request = NewsSearchRequest {
            query: "iran".to_string(),
            region: None,
            freshness: None,
            order: None,
            dir_desc: false,
            limit: None,
        };
        let err = execute_news_search(&request, "")
            .await
            .expect_err("empty token should fail");
        assert!(matches!(err, KagiError::Auth(_)));
    }

    #[test]
    fn formats_search_api_error_suffix_from_error_payload() {
        let raw = r#"{
            "meta": { "id": "abc", "api_balance": 0.0 },
            "data": null,
            "error": [{ "code": 101, "msg": "Insufficient credit to perform this request.", "ref": null }]
        }"#;

        assert_eq!(
            format_api_error_suffix(raw),
            "; Insufficient credit to perform this request."
        );
    }
}
