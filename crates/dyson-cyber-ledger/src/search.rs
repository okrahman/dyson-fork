//! Search within the viewer's read set.
//!
//! The query resolves to targets by exact canonical value or confirmed
//! alias. For each resolved target the results come in groups: direct
//! (work tagged with it), related (work tagged with a target reachable over
//! confirmed relations along an allowed path), proposed links (unconfirmed
//! relations and aliases, never expanded), and, for the whole query, text
//! mentions (whole-token matches, labelled unlinked).
//!
//! Access is applied in every SQL statement: rows of investigations outside
//! the read set, or of another user, are neither used nor counted.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use sqlx::{QueryBuilder, Row, Sqlite};

use crate::error::{LedgerError, Result};
use crate::findings::FindingStatus;
use crate::index::{LinkRow, TargetRow, decode, link_row, target_row, unsigned};
use crate::ledger::{Ledger, redact};
use crate::model::{Event, EventKind};
use crate::targets::{Relation, TagAttrs, TargetKey, TargetType, normalise, product_value};
use crate::viewer::Viewer;

/// At most this many related hits; the rest are counted.
pub const RELATED_CAP: usize = 200;
const MAX_PAGE: u32 = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    Direct,
    Related,
    Proposed,
    Text,
}

/// Pagination key: the last hit's `(investigation, epoch, seq)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    pub investigation: String,
    pub epoch: u64,
    pub seq: u64,
}

#[derive(Debug, Clone, Default)]
pub struct SearchQuery {
    pub text: String,
    /// Only this group; `None` for all of them.
    pub group: Option<Group>,
    /// Continue the direct or text group after this hit.
    pub cursor: Option<Cursor>,
    /// Hits per page (default 20, at most 200).
    pub limit: u32,
    /// Agents see proposed links only when they ask.
    pub include_proposed: bool,
    pub kinds: Vec<EventKind>,
    pub actor_kind: Option<String>,
    pub run_id: Option<String>,
    /// RFC 3339 bounds on `at`: `since <= at < until`.
    pub since: Option<String>,
    pub until: Option<String>,
    /// Search this target instead of resolving `text` (which may then be
    /// empty; when not, it still drives text mentions).
    pub target: Option<TargetKey>,
    /// Only finding events whose finding's status in force is this.
    pub status: Option<FindingStatus>,
    /// Order text mentions by relevance (BM25) instead of recency; they
    /// then page by `offset`.
    pub relevance: bool,
    pub offset: u32,
}

impl SearchQuery {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            limit: 20,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Hit {
    pub investigation: String,
    pub event: Event,
    /// The tag's attributes (version, branch, commit) for tagged hits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<TagAttrs>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct Page {
    pub hits: Vec<Hit>,
    pub next: Option<Cursor>,
    /// For relevance-ordered text mentions: the next `offset`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PathStep {
    pub relation: Relation,
    pub from: TargetKey,
    pub to: TargetKey,
    /// The event that confirmed this relation.
    pub confirmed_by: String,
    /// The investigation that asserted it.
    pub investigation: String,
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RelatedHit {
    pub target: TargetKey,
    pub path: Vec<PathStep>,
    pub hit: Hit,
    /// The version a `uses_product` step on the path names.
    pub path_version: Option<String>,
    /// The version or commit the hit's tag names.
    pub hit_version: Option<String>,
    /// False means "version not matched": they differ or one is unknown.
    pub version_matched: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct Related {
    pub hits: Vec<RelatedHit>,
    pub more_not_shown: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Resolved {
    pub target: TargetKey,
    /// The target records it resolved to, one per investigation.
    pub targets: Vec<TargetRow>,
    pub direct: Page,
    pub related: Related,
    pub proposed: Vec<LinkRow>,
    /// Sites under this domain, or domains above this site: a string
    /// fact, not a relation; never extends a path.
    pub same_domain: Vec<TargetKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InvestigationCoverage {
    pub investigation: String,
    pub last_seq: u64,
    pub indexed_events: u64,
    pub capture_gaps: Vec<String>,
    pub orphaned_lines: u64,
    pub torn_segments: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchResults {
    pub query: String,
    pub resolved: Vec<Resolved>,
    /// Unlinked: token matches, never work on a target.
    pub text_mentions: Page,
    /// Present when nothing was found, so missing history is not read as
    /// a clean target.
    pub coverage: Option<Vec<InvestigationCoverage>>,
}

impl SearchResults {
    pub fn is_empty(&self) -> bool {
        self.text_mentions.hits.is_empty()
            && self.resolved.iter().all(|resolved| {
                resolved.direct.hits.is_empty()
                    && resolved.related.hits.is_empty()
                    && resolved.related.more_not_shown == 0
                    && resolved.proposed.is_empty()
            })
    }
}

/// A whole-token FTS5 query: each word a quoted phrase, ANDed; a trailing
/// `*` asks for a prefix match.
pub(crate) fn fts_query(text: &str) -> Option<String> {
    let parts: Vec<String> = text
        .split_whitespace()
        .filter_map(|word| {
            let (word, prefix) = match word.strip_suffix('*') {
                Some(word) => (word, true),
                None => (word, false),
            };
            let cleaned: String = word.chars().filter(|&c| c != '"' && c != '*').collect();
            cleaned
                .chars()
                .any(char::is_alphanumeric)
                .then(|| format!("\"{cleaned}\"{}", if prefix { "*" } else { "" }))
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(" AND "))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dir {
    Forward,
    Back,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Uses(Dir),
    Source(Dir),
    SameSite,
    RelatedTo,
}

/// The allowed paths by start type. A path never goes up and back down;
/// one `same_site` step at the site end; one `related_to` step from the
/// start, never chained. See DESIGN-NOTES.md for the reading of "at the
/// site end".
fn patterns(start: TargetType) -> &'static [&'static [Step]] {
    use Dir::*;
    use Step::*;
    match start {
        TargetType::Site => &[
            &[Uses(Forward)],
            &[Source(Forward)],
            &[SameSite],
            &[RelatedTo],
            &[Uses(Forward), Source(Forward)],
            &[SameSite, Uses(Forward)],
            &[SameSite, Source(Forward)],
            &[SameSite, Uses(Forward), Source(Forward)],
        ],
        TargetType::Product => &[
            &[Source(Forward)],
            &[Uses(Back)],
            &[RelatedTo],
            &[Uses(Back), SameSite],
        ],
        TargetType::Repository => &[
            &[Source(Back)],
            &[RelatedTo],
            &[Source(Back), Uses(Back)],
            &[Source(Back), SameSite],
            &[Source(Back), Uses(Back), SameSite],
        ],
        TargetType::Domain => &[&[RelatedTo]],
    }
}

/// The node an edge leads to from `node` for this step, if it applies.
fn follow(step: Step, edge: &LinkRow, node: &TargetKey) -> Option<TargetKey> {
    let relation = Relation::parse(&edge.rel)?;
    let directed = |dir: Dir| match dir {
        Dir::Forward => (edge.from == *node).then(|| edge.to.clone()),
        Dir::Back => (edge.to == *node).then(|| edge.from.clone()),
    };
    let either = || {
        if edge.from == *node {
            Some(edge.to.clone())
        } else if edge.to == *node {
            Some(edge.from.clone())
        } else {
            None
        }
    };
    match (step, relation) {
        (Step::Uses(dir), Relation::UsesProduct)
        | (Step::Source(dir), Relation::SourceRepository) => directed(dir),
        (Step::SameSite, Relation::SameSite) | (Step::RelatedTo, Relation::RelatedTo) => either(),
        _ => None,
    }
}

fn walk(
    pattern: &[Step],
    node: &TargetKey,
    edges: &[LinkRow],
    path: &mut Vec<PathStep>,
    visited: &mut BTreeSet<TargetKey>,
    out: &mut Vec<(TargetKey, Vec<PathStep>)>,
) {
    let Some((&step, rest)) = pattern.split_first() else {
        out.push((node.clone(), path.clone()));
        return;
    };
    for edge in edges {
        let Some(next) = follow(step, edge, node) else {
            continue;
        };
        if visited.contains(&next) {
            continue;
        }
        let (from, to) = if edge.from == *node {
            (edge.from.clone(), edge.to.clone())
        } else {
            (edge.to.clone(), edge.from.clone())
        };
        visited.insert(next.clone());
        path.push(PathStep {
            relation: Relation::parse(&edge.rel).expect("checked in follow"),
            from,
            to,
            confirmed_by: edge.state_event.clone(),
            investigation: edge.investigation.clone(),
            version: edge.version.clone(),
        });
        walk(rest, &next, edges, path, visited, out);
        path.pop();
        visited.remove(&next);
    }
}

/// Targets reachable from `start` along allowed paths over `edges`
/// (confirmed relations only), each with its shortest path.
fn reachable(start: &TargetKey, edges: &[LinkRow]) -> Vec<(TargetKey, Vec<PathStep>)> {
    let mut found: Vec<(TargetKey, Vec<PathStep>)> = Vec::new();
    let mut seen = BTreeSet::from([start.clone()]);
    let mut pats: Vec<&[Step]> = patterns(start.kind).to_vec();
    pats.sort_by_key(|pattern| pattern.len());
    for pattern in pats {
        let mut out = Vec::new();
        let mut visited = BTreeSet::from([start.clone()]);
        walk(
            pattern,
            start,
            edges,
            &mut Vec::new(),
            &mut visited,
            &mut out,
        );
        for (node, path) in out {
            if seen.insert(node.clone()) {
                found.push((node, path));
            }
        }
    }
    found
}

struct Scope {
    user_key: String,
    invs: String,
}

fn push_filters(builder: &mut QueryBuilder<'_, Sqlite>, query: &SearchQuery) {
    if !query.kinds.is_empty() {
        let kinds: Vec<&str> = query.kinds.iter().map(|kind| kind.as_str()).collect();
        builder
            .push(" AND e.kind IN (SELECT value FROM json_each(")
            .push_bind(serde_json::to_string(&kinds).unwrap_or_default())
            .push("))");
    }
    if let Some(actor) = &query.actor_kind {
        builder
            .push(" AND e.actor_kind = ")
            .push_bind(actor.clone());
    }
    if let Some(run) = &query.run_id {
        builder.push(" AND e.run_id = ").push_bind(run.clone());
    }
    if let Some(since) = &query.since {
        builder.push(" AND e.at >= ").push_bind(since.clone());
    }
    if let Some(until) = &query.until {
        builder.push(" AND e.at < ").push_bind(until.clone());
    }
    if let Some(status) = query.status {
        // The status in force of the finding the event is about:
        // the latest `finding_status`, else `candidate`.
        builder
            .push(
                " AND (e.kind = 'finding_created' OR json_extract(e.line, '$.data.finding') IS NOT NULL)
                  AND COALESCE((SELECT json_extract(s.line, '$.data.status') FROM events s
                      WHERE s.inv = e.inv AND s.kind = 'finding_status'
                        AND json_extract(s.line, '$.data.finding') = (CASE WHEN e.kind = 'finding_created'
                            THEN e.id ELSE json_extract(e.line, '$.data.finding') END)
                      ORDER BY s.seq DESC LIMIT 1), 'candidate') = ",
            )
            .push_bind(status.as_str());
    }
}

fn push_cursor(builder: &mut QueryBuilder<'_, Sqlite>, after: Option<&(String, Cursor)>) {
    if let Some((at, cursor)) = after {
        builder
            .push(" AND (e.at, e.inv, e.epoch, e.seq) < (")
            .push_bind(at.clone())
            .push(", ")
            .push_bind(cursor.investigation.clone())
            .push(", ")
            .push_bind(cursor.epoch as i64)
            .push(", ")
            .push_bind(cursor.seq as i64)
            .push(")");
    }
}

const ORDER: &str =
    " GROUP BY e.row ORDER BY e.at DESC, e.inv DESC, e.epoch DESC, e.seq DESC LIMIT ";

fn tag_of(row: &sqlx::sqlite::SqliteRow) -> TagAttrs {
    TagAttrs {
        version: row.try_get("version").ok().flatten(),
        branch: row.try_get("branch").ok().flatten(),
        commit: row.try_get("commit").ok().flatten(),
    }
}

impl Ledger {
    /// Search the viewer's read set. See the module documentation.
    pub async fn search(&self, viewer: &Viewer, query: &SearchQuery) -> Result<SearchResults> {
        let text = query.text.trim();
        if text.len() > 512 || (text.is_empty() && query.target.is_none()) {
            return Err(LedgerError::invalid(
                "Search needs a target or 1 to 512 bytes of text",
            ));
        }
        let limit = if query.limit == 0 {
            20
        } else {
            query.limit.min(MAX_PAGE)
        };
        let invs = self.readable(viewer);
        let ids: Vec<&str> = invs.iter().map(|inv| inv.id.as_str()).collect();
        let scope = Scope {
            user_key: viewer.user_key().to_owned(),
            invs: serde_json::to_string(&ids)?,
        };
        let after = match &query.cursor {
            Some(cursor) => Some((self.cursor_at(&scope, cursor).await?, cursor.clone())),
            None => None,
        };
        let wants = |group: Group| query.group.is_none_or(|wanted| wanted == group);
        let mut resolved = Vec::new();
        let keys = match &query.target {
            Some(key) => {
                if self.resolved_rows(&scope, key).await?.is_empty() {
                    Vec::new()
                } else {
                    vec![key.clone()]
                }
            }
            None => self.resolve(&scope, text).await?,
        };
        for key in keys {
            let targets = self.resolved_rows(&scope, &key).await?;
            let direct = if wants(Group::Direct) {
                self.tagged(viewer, &scope, &key, query, after.as_ref(), limit)
                    .await?
            } else {
                Page::default()
            };
            let related = if wants(Group::Related) {
                self.related(viewer, &scope, &key, query).await?
            } else {
                Related::default()
            };
            let proposed =
                if wants(Group::Proposed) && (query.include_proposed || viewer.is_operator()) {
                    self.proposed(&scope, &key).await?
                } else {
                    Vec::new()
                };
            let same_domain = self.same_domain(&scope, &key).await?;
            resolved.push(Resolved {
                target: key,
                targets,
                direct,
                related,
                proposed,
                same_domain,
            });
        }
        let text_mentions = if wants(Group::Text) && !text.is_empty() {
            let keys: Vec<String> = resolved.iter().map(|r| r.target.to_string()).collect();
            self.mentions(viewer, &scope, text, &keys, query, after.as_ref(), limit)
                .await?
        } else {
            Page::default()
        };
        let mut results = SearchResults {
            query: text.to_owned(),
            resolved,
            text_mentions,
            coverage: None,
        };
        if results.is_empty() {
            let mut coverage = Vec::new();
            for inv in &invs {
                let last_seq = inv.writer.lock().await.last_seq;
                let integrity = inv.integrity();
                coverage.push(InvestigationCoverage {
                    investigation: inv.id.clone(),
                    last_seq,
                    indexed_events: self.index.count(&inv.user_key, &inv.id).await?,
                    capture_gaps: self
                        .index
                        .of_kinds(&inv.user_key, &inv.id, &[EventKind::CaptureGap])
                        .await?
                        .into_iter()
                        .map(|event| event.id)
                        .collect(),
                    orphaned_lines: integrity.orphans.iter().map(|orphan| orphan.lines).sum(),
                    torn_segments: integrity.torn,
                });
            }
            results.coverage = Some(coverage);
        }
        Ok(results)
    }

    async fn cursor_at(&self, scope: &Scope, cursor: &Cursor) -> Result<String> {
        sqlx::query_scalar(
            "SELECT at FROM events WHERE user_key = ? AND inv IN (SELECT value FROM json_each(?))
               AND inv = ? AND epoch = ? AND seq = ?",
        )
        .bind(&scope.user_key)
        .bind(&scope.invs)
        .bind(&cursor.investigation)
        .bind(cursor.epoch as i64)
        .bind(cursor.seq as i64)
        .fetch_optional(&self.index.pool)
        .await?
        .ok_or_else(|| LedgerError::invalid("Unknown cursor"))
    }

    /// Canonical keys the text names exactly, or through a confirmed alias,
    /// among targets in the read set.
    async fn resolve(&self, scope: &Scope, text: &str) -> Result<Vec<TargetKey>> {
        let mut candidates: Vec<TargetKey> = TargetType::ALL
            .into_iter()
            .filter_map(|kind| {
                normalise(kind, text)
                    .ok()
                    .map(|value| TargetKey::new(kind, value))
            })
            .collect();
        if let Some((vendor, name)) = text.split_once('/')
            && let Ok(value) = product_value(Some(vendor), name)
        {
            candidates.push(TargetKey::new(TargetType::Product, value));
        }
        let mut found = BTreeSet::new();
        for candidate in candidates {
            let direct: Option<i64> = sqlx::query_scalar(
                "SELECT 1 FROM targets WHERE user_key = ? AND inv IN (SELECT value FROM json_each(?))
                   AND type = ? AND value = ? LIMIT 1",
            )
            .bind(&scope.user_key)
            .bind(&scope.invs)
            .bind(candidate.kind.as_str())
            .bind(&candidate.value)
            .fetch_optional(&self.index.pool)
            .await?;
            if direct.is_some() {
                found.insert(candidate.clone());
            }
            let aliased = sqlx::query(
                "SELECT DISTINCT from_type, from_value FROM links
                 WHERE link = 'alias' AND state = 'confirmed' AND user_key = ?
                   AND inv IN (SELECT value FROM json_each(?)) AND to_type = ? AND to_value = ?",
            )
            .bind(&scope.user_key)
            .bind(&scope.invs)
            .bind(candidate.kind.as_str())
            .bind(&candidate.value)
            .fetch_all(&self.index.pool)
            .await?;
            for row in aliased {
                if let Some(kind) = TargetType::parse(&row.get::<String, _>("from_type")) {
                    found.insert(TargetKey::new(kind, row.get::<String, _>("from_value")));
                }
            }
        }
        Ok(found.into_iter().collect())
    }

    async fn resolved_rows(&self, scope: &Scope, key: &TargetKey) -> Result<Vec<TargetRow>> {
        let rows = sqlx::query(
            "SELECT * FROM targets WHERE user_key = ? AND inv IN (SELECT value FROM json_each(?))
               AND type = ? AND value = ? ORDER BY inv",
        )
        .bind(&scope.user_key)
        .bind(&scope.invs)
        .bind(key.kind.as_str())
        .bind(&key.value)
        .fetch_all(&self.index.pool)
        .await?;
        Ok(rows.iter().filter_map(target_row).collect())
    }

    /// Events tagged with `key`, newest first.
    async fn tagged(
        &self,
        viewer: &Viewer,
        scope: &Scope,
        key: &TargetKey,
        query: &SearchQuery,
        after: Option<&(String, Cursor)>,
        limit: u32,
    ) -> Result<Page> {
        let mut builder = QueryBuilder::<Sqlite>::new(
            "SELECT e.line, e.inv, e.epoch, e.seq, t.version, t.branch, t.\"commit\" AS \"commit\"
             FROM tags t JOIN events e ON e.row = t.event_row WHERE t.user_key = ",
        );
        builder
            .push_bind(scope.user_key.clone())
            .push(" AND e.user_key = ")
            .push_bind(scope.user_key.clone())
            .push(" AND t.inv IN (SELECT value FROM json_each(")
            .push_bind(scope.invs.clone())
            .push(")) AND t.type = ")
            .push_bind(key.kind.as_str())
            .push(" AND t.value = ")
            .push_bind(key.value.clone())
            .push(" AND e.kind NOT IN ('target_created', 'target_alias', 'target_relation')");
        push_filters(&mut builder, query);
        push_cursor(&mut builder, after);
        builder.push(ORDER).push_bind(i64::from(limit) + 1);
        let rows = builder.build().fetch_all(&self.index.pool).await?;
        Self::page(viewer, &rows, limit, true)
    }

    fn page(
        viewer: &Viewer,
        rows: &[sqlx::sqlite::SqliteRow],
        limit: u32,
        tagged: bool,
    ) -> Result<Page> {
        let mut hits = Vec::new();
        for row in rows.iter().take(limit as usize) {
            let event = redact(viewer, decode(&row.get::<String, _>("line"))?);
            hits.push(Hit {
                investigation: row.get("inv"),
                event,
                tag: tagged.then(|| tag_of(row)),
            });
        }
        let next = (rows.len() > limit as usize)
            .then(|| hits.last())
            .flatten()
            .map(|hit| Cursor {
                investigation: hit.investigation.clone(),
                epoch: hit.event.epoch,
                seq: hit.event.seq,
            });
        Ok(Page {
            hits,
            next,
            next_offset: None,
        })
    }

    async fn count_tagged(
        &self,
        scope: &Scope,
        key: &TargetKey,
        query: &SearchQuery,
    ) -> Result<u64> {
        let mut builder = QueryBuilder::<Sqlite>::new(
            "SELECT COUNT(DISTINCT e.row) FROM tags t JOIN events e ON e.row = t.event_row WHERE t.user_key = ",
        );
        builder
            .push_bind(scope.user_key.clone())
            .push(" AND t.inv IN (SELECT value FROM json_each(")
            .push_bind(scope.invs.clone())
            .push(")) AND t.type = ")
            .push_bind(key.kind.as_str())
            .push(" AND t.value = ")
            .push_bind(key.value.clone())
            .push(" AND e.kind NOT IN ('target_created', 'target_alias', 'target_relation')");
        push_filters(&mut builder, query);
        let count: i64 = builder
            .build_query_scalar()
            .fetch_one(&self.index.pool)
            .await?;
        Ok(unsigned(count))
    }

    async fn related(
        &self,
        viewer: &Viewer,
        scope: &Scope,
        start: &TargetKey,
        query: &SearchQuery,
    ) -> Result<Related> {
        let rows = sqlx::query(
            "SELECT * FROM links WHERE link = 'relation' AND state = 'confirmed' AND user_key = ?
               AND inv IN (SELECT value FROM json_each(?)) ORDER BY inv, first_event",
        )
        .bind(&scope.user_key)
        .bind(&scope.invs)
        .fetch_all(&self.index.pool)
        .await?;
        let edges: Vec<LinkRow> = rows.iter().filter_map(link_row).collect();
        let mut related = Related::default();
        for (node, path) in reachable(start, &edges) {
            let room = RELATED_CAP.saturating_sub(related.hits.len());
            let total = self.count_tagged(scope, &node, query).await?;
            if room == 0 {
                related.more_not_shown += total;
                continue;
            }
            let page = self
                .tagged(viewer, scope, &node, query, None, room as u32)
                .await?;
            related.more_not_shown += total.saturating_sub(page.hits.len() as u64);
            let path_version = path
                .iter()
                .find(|step| step.relation == Relation::UsesProduct)
                .and_then(|step| step.version.clone());
            for hit in page.hits {
                let hit_version = hit
                    .tag
                    .as_ref()
                    .and_then(|tag| tag.version.clone().or_else(|| tag.commit.clone()));
                related.hits.push(RelatedHit {
                    target: node.clone(),
                    path: path.clone(),
                    version_matched: path_version.is_some() && path_version == hit_version,
                    path_version: path_version.clone(),
                    hit_version,
                    hit,
                });
            }
        }
        Ok(related)
    }

    async fn proposed(&self, scope: &Scope, key: &TargetKey) -> Result<Vec<LinkRow>> {
        let rows = sqlx::query(
            "SELECT * FROM links WHERE state = 'proposed' AND user_key = ?
               AND inv IN (SELECT value FROM json_each(?))
               AND ((from_type = ? AND from_value = ?) OR (to_type = ? AND to_value = ?))
             ORDER BY inv, first_event",
        )
        .bind(&scope.user_key)
        .bind(&scope.invs)
        .bind(key.kind.as_str())
        .bind(&key.value)
        .bind(key.kind.as_str())
        .bind(&key.value)
        .fetch_all(&self.index.pool)
        .await?;
        Ok(rows.iter().filter_map(link_row).collect())
    }

    async fn same_domain(&self, scope: &Scope, key: &TargetKey) -> Result<Vec<TargetKey>> {
        let other = match key.kind {
            TargetType::Domain => TargetType::Site,
            TargetType::Site => TargetType::Domain,
            _ => return Ok(Vec::new()),
        };
        let values: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT value FROM targets WHERE user_key = ?
               AND inv IN (SELECT value FROM json_each(?)) AND type = ? ORDER BY value",
        )
        .bind(&scope.user_key)
        .bind(&scope.invs)
        .bind(other.as_str())
        .fetch_all(&self.index.pool)
        .await?;
        let under =
            |site: &str, domain: &str| site == domain || site.ends_with(&format!(".{domain}"));
        Ok(values
            .into_iter()
            .filter(|value| match key.kind {
                TargetType::Domain => under(value, &key.value),
                _ => under(&key.value, value),
            })
            .map(|value| TargetKey::new(other, value))
            .collect())
    }

    /// Whole-token text matches not tagged with a resolved target.
    #[allow(clippy::too_many_arguments)]
    async fn mentions(
        &self,
        viewer: &Viewer,
        scope: &Scope,
        text: &str,
        resolved: &[String],
        query: &SearchQuery,
        after: Option<&(String, Cursor)>,
        limit: u32,
    ) -> Result<Page> {
        let Some(expression) = fts_query(text) else {
            return Ok(Page::default());
        };
        // Agents search body, titles, tool names and arguments; tool
        // result excerpts are the operator's.
        let expression = if viewer.is_operator() {
            expression
        } else {
            format!("{{text}} : ({expression})")
        };
        let mut builder = QueryBuilder::<Sqlite>::new(
            "SELECT e.line, e.inv, e.epoch, e.seq FROM events_fts f JOIN events e ON e.row = f.rowid
             WHERE events_fts MATCH ",
        );
        builder
            .push_bind(expression)
            .push(" AND e.user_key = ")
            .push_bind(scope.user_key.clone())
            .push(" AND e.inv IN (SELECT value FROM json_each(")
            .push_bind(scope.invs.clone())
            .push(
                ")) AND NOT EXISTS (SELECT 1 FROM tags t WHERE t.event_row = e.row
                   AND (t.type || ':' || t.value) IN (SELECT value FROM json_each(",
            )
            .push_bind(serde_json::to_string(resolved)?)
            .push(")))");
        push_filters(&mut builder, query);
        if query.relevance {
            builder
                .push(" ORDER BY bm25(events_fts), e.at DESC, e.seq DESC LIMIT ")
                .push_bind(i64::from(limit) + 1)
                .push(" OFFSET ")
                .push_bind(i64::from(query.offset));
            let rows = builder.build().fetch_all(&self.index.pool).await?;
            let mut page = Self::page(viewer, &rows, limit, false)?;
            page.next = None;
            page.next_offset =
                (rows.len() > limit as usize).then(|| query.offset.saturating_add(limit));
            return Ok(page);
        }
        push_cursor(&mut builder, after);
        builder.push(ORDER).push_bind(i64::from(limit) + 1);
        let rows = builder.build().fetch_all(&self.index.pool).await?;
        Self::page(viewer, &rows, limit, false)
    }
}

/// Exposed for tests: the reachable targets over the given edges.
#[cfg(test)]
pub(crate) fn reachable_for_test(
    start: &TargetKey,
    edges: &[LinkRow],
) -> std::collections::BTreeMap<TargetKey, usize> {
    reachable(start, edges)
        .into_iter()
        .map(|(node, path)| (node, path.len()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authz::LinkState;

    #[test]
    fn fts_queries_are_whole_token_with_explicit_prefix() {
        assert_eq!(fts_query("wordpress").as_deref(), Some("\"wordpress\""));
        assert_eq!(fts_query("word*").as_deref(), Some("\"word\"*"));
        assert_eq!(fts_query("a\"b c").as_deref(), Some("\"ab\" AND \"c\""));
        assert_eq!(fts_query("  ** \"\" "), None);
    }

    fn edge(rel: Relation, from: TargetKey, to: TargetKey) -> LinkRow {
        LinkRow {
            investigation: "i".into(),
            link: "relation".into(),
            rel: rel.as_str().into(),
            from_target: from.to_string(),
            from,
            to_target: Some(to.to_string()),
            to,
            state: LinkState::Confirmed,
            version: None,
            first_event: "e".into(),
            state_event: "e".into(),
            proposer: "operator".into(),
            run_id: None,
        }
    }

    #[test]
    fn paths_never_go_up_and_back_down() {
        let site = TargetKey::new(TargetType::Site, "a.example");
        let other = TargetKey::new(TargetType::Site, "b.example");
        let wp = TargetKey::new(TargetType::Product, "wordpress");
        let repo = TargetKey::new(TargetType::Repository, "github.com/wordpress/wordpress");
        let edges = vec![
            edge(Relation::UsesProduct, site.clone(), wp.clone()),
            edge(Relation::UsesProduct, other.clone(), wp.clone()),
            edge(Relation::SourceRepository, wp.clone(), repo.clone()),
        ];
        let from_site = reachable_for_test(&site, &edges);
        assert_eq!(from_site.get(&wp), Some(&1));
        assert_eq!(from_site.get(&repo), Some(&2));
        assert!(!from_site.contains_key(&other), "site → product → site");
        let from_product = reachable_for_test(&wp, &edges);
        assert!(from_product.contains_key(&site) && from_product.contains_key(&other));
        let from_repo = reachable_for_test(&repo, &edges);
        assert!(from_repo.contains_key(&wp) && from_repo.contains_key(&site));
    }

    #[test]
    fn related_to_and_same_site_are_single_steps() {
        let a = TargetKey::new(TargetType::Site, "a.example");
        let b = TargetKey::new(TargetType::Site, "b.example");
        let c = TargetKey::new(TargetType::Site, "c.example");
        let d = TargetKey::new(TargetType::Domain, "d.example");
        let edges = vec![
            edge(Relation::SameSite, a.clone(), b.clone()),
            edge(Relation::SameSite, b.clone(), c.clone()),
            edge(Relation::RelatedTo, a.clone(), d.clone()),
            edge(Relation::RelatedTo, d.clone(), c.clone()),
        ];
        let reached = reachable_for_test(&a, &edges);
        assert!(reached.contains_key(&b));
        assert!(reached.contains_key(&d));
        assert!(
            !reached.contains_key(&c),
            "no chained same_site or related_to"
        );
    }
}
