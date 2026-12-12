//! Targets, relations and search: the search half of acceptance step 1.

mod common;

use common::*;
use dyson_cyber_ledger::{
    Caller, Draft, EventKind, Group, Ledger, LedgerError, Ref, RunState, SearchQuery,
    SearchResults, TargetKey, TargetType, Viewer, WriteBudget,
};
use serde_json::json;

const USER: &str = "auth0|operator";

struct World {
    fixture: Fixture,
    inv: String,
    site: String,
    product: String,
    repo: String,
    other_site: String,
    strix_run: String,
    mantis_run: String,
    uses: String,
}

/// The design's example: wordpresssite.com uses WordPress, whose source is
/// github.com/wordpress/wordpress; a Mantis run is tagged with that
/// repository; otherblog.example also runs WordPress.
async fn world(confirm: bool) -> (World, Ledger) {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let inv = investigation(&ledger, USER, "Blog review").await;
    let op = operator(USER);
    let site = target(
        &ledger,
        USER,
        &inv,
        TargetType::Site,
        "https://WordPressSite.com/",
    )
    .await;
    let product = target(&ledger, USER, &inv, TargetType::Product, "WordPress").await;
    let repo = target(
        &ledger,
        USER,
        &inv,
        TargetType::Repository,
        "https://github.com/WordPress/WordPress",
    )
    .await;
    let other_site = target(&ledger, USER, &inv, TargetType::Site, "otherblog.example").await;
    let domain = target(
        &ledger,
        USER,
        &inv,
        TargetType::Domain,
        "wordpressfans.example",
    )
    .await;
    let strix_run = fixture.runs.add_run(Some(USER), RunState::Findings);
    let mantis_run = fixture.runs.add_run(Some(USER), RunState::Completed);
    let strix = Caller::run(USER, "strix", &strix_run, &inv, [], WriteBudget::new(200)).unwrap();

    // Strix proposes the product; the operator confirms (or not).
    let uses = relation(
        &ledger,
        &strix,
        &inv,
        "uses_product",
        &site,
        &product,
        "proposed",
    )
    .await;
    relation(
        &ledger,
        &strix,
        &inv,
        "source_repository",
        &product,
        &repo,
        "proposed",
    )
    .await;
    relation(
        &ledger,
        &op,
        &inv,
        "uses_product",
        &other_site,
        &product,
        "confirmed",
    )
    .await;
    if confirm {
        relation(
            &ledger,
            &op,
            &inv,
            "uses_product",
            &site,
            &product,
            "confirmed",
        )
        .await;
        relation(
            &ledger,
            &op,
            &inv,
            "source_repository",
            &product,
            &repo,
            "confirmed",
        )
        .await;
    }
    tagged_note(
        &ledger,
        &strix,
        &inv,
        &site,
        "Login form reflects the redirect parameter",
    )
    .await;
    ledger
        .append(
            &op,
            &inv,
            Draft::new(EventKind::RunLinked, "Mantis source review")
                .with_data(json!({"run_id": mantis_run}))
                .with_ref({
                    let mut tag = Ref::target(&repo);
                    tag.commit = Some("abc123".into());
                    tag
                }),
        )
        .await
        .unwrap();
    tagged_note(&ledger, &op, &inv, &other_site, "Comment spam on otherblog").await;
    tagged_note(&ledger, &op, &inv, &domain, "Passive map of the fan domain").await;
    note(
        &ledger,
        &op,
        &inv,
        "Also seen on my-wordpress.example.com, not in scope",
    )
    .await;
    note(
        &ledger,
        &op,
        &inv,
        "wordpresssite.com came up in the scope call",
    )
    .await;
    (
        World {
            fixture,
            inv,
            site,
            product,
            repo,
            other_site,
            strix_run,
            mantis_run,
            uses: uses.id,
        },
        ledger,
    )
}

async fn search(ledger: &Ledger, text: &str) -> SearchResults {
    ledger
        .search(&Viewer::operator(USER).unwrap(), &SearchQuery::new(text))
        .await
        .unwrap()
}

fn bodies(hits: &[dyson_cyber_ledger::Hit]) -> Vec<String> {
    hits.iter().map(|hit| hit.event.body.clone()).collect()
}

#[tokio::test]
async fn searching_the_site_returns_its_work_and_related_work_with_paths() {
    let (world, ledger) = world(true).await;
    let results = search(&ledger, "WordPressSite.com.").await;
    assert_eq!(results.resolved.len(), 1);
    let site = &results.resolved[0];
    assert_eq!(
        site.target,
        TargetKey::new(TargetType::Site, "wordpresssite.com")
    );
    assert_eq!(
        bodies(&site.direct.hits),
        ["Login form reflects the redirect parameter"]
    );
    let related: Vec<(&str, usize, &str)> = site
        .related
        .hits
        .iter()
        .map(|hit| {
            (
                hit.target.value.as_str(),
                hit.path.len(),
                hit.hit.event.body.as_str(),
            )
        })
        .collect();
    assert_eq!(
        related,
        [("github.com/wordpress/wordpress", 2, "Mantis source review")]
    );
    let hit = &site.related.hits[0];
    assert_eq!(hit.path[0].from.value, "wordpresssite.com");
    assert_eq!(hit.path[0].to.value, "wordpress");
    assert_eq!(hit.path[1].to.value, "github.com/wordpress/wordpress");
    assert!(hit.path.iter().all(|step| step.investigation == world.inv));
    assert!(!hit.path[0].confirmed_by.is_empty() && hit.path[0].confirmed_by != world.uses);
    assert_eq!(hit.hit_version.as_deref(), Some("abc123"));
    assert!(!hit.version_matched, "version not matched");
    // Never otherblog: site → product → site is refused.
    let everything = serde_json::to_string(&results).unwrap();
    assert!(!everything.contains("Comment spam"));
    // The bare mention is a text mention, unlinked; the tagged one is not.
    assert_eq!(
        bodies(&results.text_mentions.hits),
        ["wordpresssite.com came up in the scope call"]
    );
    assert!(results.coverage.is_none());
}

#[tokio::test]
async fn searching_the_product_returns_sites_and_source_but_text_only_whole_tokens() {
    let (world, ledger) = world(true).await;
    let results = search(&ledger, "wordpress").await;
    let keys: Vec<&TargetKey> = results.resolved.iter().map(|r| &r.target).collect();
    assert_eq!(keys, [&TargetKey::new(TargetType::Product, "wordpress")]);
    let product = &results.resolved[0];
    assert!(product.direct.hits.is_empty());
    let mut related: Vec<&str> = product
        .related
        .hits
        .iter()
        .map(|h| h.hit.event.body.as_str())
        .collect();
    related.sort_unstable();
    // product → repository and product ← site (confirmed relations). The
    // table allows product ← site, so otherblog's confirmed use of
    // WordPress is related work here; see DESIGN-NOTES.md.
    assert_eq!(
        related,
        [
            "Comment spam on otherblog",
            "Login form reflects the redirect parameter",
            "Mantis source review",
        ]
    );
    // Whole-token: `wordpress` matches my-wordpress.example.com, never
    // wordpresssite.com or wordpressfans.example; only under Text mentions.
    assert_eq!(
        bodies(&results.text_mentions.hits),
        ["Also seen on my-wordpress.example.com, not in scope"]
    );
    assert!(
        results
            .text_mentions
            .hits
            .iter()
            .all(|hit| hit.tag.is_none())
    );
    let everything = serde_json::to_string(&results).unwrap();
    assert!(!everything.contains("Passive map of the fan domain"));
    // A prefix needs an explicit `*`.
    let prefix = search(&ledger, "wordpresss*").await;
    assert_eq!(
        bodies(&prefix.text_mentions.hits),
        ["wordpresssite.com came up in the scope call"]
    );
    let _ = (&world.other_site, &world.strix_run, &world.mantis_run);
}

#[tokio::test]
async fn proposed_links_never_expand_and_rejected_ones_stop_expansion() {
    let (world, ledger) = world(false).await;
    let results = search(&ledger, "wordpresssite.com").await;
    let site = &results.resolved[0];
    assert!(site.related.hits.is_empty(), "proposals do not expand");
    let proposed: Vec<(&str, &str)> = site
        .proposed
        .iter()
        .map(|link| (link.rel.as_str(), link.to.value.as_str()))
        .collect();
    assert_eq!(proposed, [("uses_product", "wordpress")]);
    assert_eq!(site.proposed[0].proposer, "strix");
    // Agents see proposed links only on request.
    let strix = Caller::run(
        USER,
        "strix",
        &world.strix_run,
        &world.inv,
        [],
        WriteBudget::new(5),
    )
    .unwrap();
    let mut query = SearchQuery::new("wordpresssite.com");
    let quiet = ledger.search(strix.viewer(), &query).await.unwrap();
    assert!(quiet.resolved[0].proposed.is_empty());
    query.include_proposed = true;
    let asked = ledger.search(strix.viewer(), &query).await.unwrap();
    assert_eq!(asked.resolved[0].proposed.len(), 1);

    // Confirm, then reject the source link: expansion stops there.
    let op = operator(USER);
    relation(
        &ledger,
        &op,
        &world.inv,
        "uses_product",
        &world.site,
        &world.product,
        "confirmed",
    )
    .await;
    relation(
        &ledger,
        &op,
        &world.inv,
        "source_repository",
        &world.product,
        &world.repo,
        "rejected",
    )
    .await;
    // A later proposal does not undo the operator's decision.
    relation(
        &ledger,
        &strix,
        &world.inv,
        "source_repository",
        &world.product,
        &world.repo,
        "proposed",
    )
    .await;
    let results = search(&ledger, "wordpresssite.com").await;
    let site = &results.resolved[0];
    assert!(site.related.hits.is_empty(), "{:?}", site.related.hits);
    assert!(site.proposed.is_empty());
    let product = search(&ledger, "wordpress").await;
    assert!(
        product.resolved[0]
            .related
            .hits
            .iter()
            .all(|hit| hit.target.kind != TargetType::Repository)
    );
    // Only the operator confirms.
    let error = ledger
        .append(
            &strix,
            &world.inv,
            Draft::new(EventKind::TargetRelation, "").with_data(json!({
                "relation": "source_repository", "from": world.product, "to": world.repo, "state": "confirmed"
            })),
        )
        .await
        .unwrap_err();
    assert_eq!(error.status(), 403);
}

#[tokio::test]
async fn aliases_resolve_only_when_confirmed() {
    let (world, ledger) = world(true).await;
    let strix = Caller::run(
        USER,
        "strix",
        &world.strix_run,
        &world.inv,
        [],
        WriteBudget::new(5),
    )
    .unwrap();
    let alias = |state: &str| {
        Draft::new(EventKind::TargetAlias, "").with_data(json!({
            "target": world.site, "alias": "https://www.WordPressSite.com", "state": state
        }))
    };
    ledger
        .append(&strix, &world.inv, alias("proposed"))
        .await
        .unwrap();
    let before = search(&ledger, "www.wordpresssite.com").await;
    assert!(before.resolved.is_empty());
    ledger
        .append(&operator(USER), &world.inv, alias("confirmed"))
        .await
        .unwrap();
    let after = search(&ledger, "www.wordpresssite.com").await;
    assert_eq!(
        after
            .resolved
            .iter()
            .map(|r| r.target.value.as_str())
            .collect::<Vec<_>>(),
        ["wordpresssite.com"]
    );
}

#[tokio::test]
async fn an_empty_result_states_coverage_and_capture_gaps() {
    let (world, ledger) = world(true).await;
    let importer = Caller::importer(USER, "strix", &world.inv).unwrap();
    let gap = ledger
        .append(
            &importer,
            &world.inv,
            Draft::new(EventKind::CaptureGap, "agents.db unreadable")
                .with_data(json!({"source": "strix", "reason": "unreadable"})),
        )
        .await
        .unwrap();
    let results = search(&ledger, "never-mentioned.example").await;
    assert!(results.is_empty());
    let coverage = results.coverage.unwrap();
    assert_eq!(coverage.len(), 1);
    assert_eq!(coverage[0].investigation, world.inv);
    assert_eq!(coverage[0].capture_gaps, [gap.id]);
    assert!(coverage[0].indexed_events > 10);
}

#[tokio::test]
async fn pagination_runs_on_the_event_key() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let inv = investigation(&ledger, USER, "Pages").await;
    let op = operator(USER);
    for n in 0..7 {
        note(&ledger, &op, &inv, &format!("token-{n} pagination marker")).await;
    }
    let viewer = Viewer::operator(USER).unwrap();
    let mut query = SearchQuery::new("marker");
    query.limit = 3;
    query.group = Some(Group::Text);
    let mut seen = Vec::new();
    loop {
        let page = ledger.search(&viewer, &query).await.unwrap().text_mentions;
        seen.extend(page.hits.iter().map(|hit| hit.event.seq));
        match page.next {
            Some(cursor) => query.cursor = Some(cursor),
            None => break,
        }
    }
    assert_eq!(seen, [8, 7, 6, 5, 4, 3, 2], "newest first, no repeats");
}

async fn snapshot(ledger: &Ledger, inv: &str) -> Vec<serde_json::Value> {
    let viewer = Viewer::operator(USER).unwrap();
    let mut out = Vec::new();
    for text in [
        "wordpress",
        "wordpresssite.com",
        "github.com/wordpress/wordpress",
        "otherblog.example",
        "scope",
    ] {
        out.push(serde_json::to_value(search(ledger, text).await).unwrap());
    }
    out.push(
        serde_json::to_value(ledger.events_after(&viewer, inv, 0, 200).await.unwrap()).unwrap(),
    );
    out.push(serde_json::to_value(ledger.targets(&viewer, inv).await.unwrap()).unwrap());
    out.push(serde_json::to_value(ledger.findings(&viewer, inv).await.unwrap()).unwrap());
    out
}

#[tokio::test]
async fn rebuilding_the_index_gives_identical_results() {
    let (world, ledger) = world(true).await;
    let before = snapshot(&ledger, &world.inv).await;
    drop(ledger);
    world.fixture.remove_index();
    assert!(!world.fixture.state_dir().join("index.sqlite").exists());
    let ledger = world.fixture.open().await;
    let after = snapshot(&ledger, &world.inv).await;
    assert_eq!(before, after);
}

#[tokio::test]
async fn target_values_are_normalised_on_the_way_in() {
    let fixture = Fixture::new();
    let ledger = fixture.open().await;
    let inv = investigation(&ledger, USER, "Normalise").await;
    let op = operator(USER);
    let create = |kind: &str, value: &str| {
        Draft::new(EventKind::TargetCreated, "").with_data(json!({"type": kind, "value": value}))
    };
    let site = ledger
        .append(
            &op,
            &inv,
            create("site", "HTTPS://Shop.Example.COM.:8443/cart"),
        )
        .await
        .unwrap();
    assert_eq!(site.data["value"], "shop.example.com");
    assert_eq!(site.data["display"], "HTTPS://Shop.Example.COM.:8443/cart");
    // The same site again, spelled differently, is a conflict.
    let again = ledger
        .append(&op, &inv, create("site", "shop.example.com"))
        .await
        .unwrap_err();
    assert!(matches!(again, LedgerError::Conflict(_)));
    let idna = ledger
        .append(&op, &inv, create("site", "bücher.example"))
        .await
        .unwrap();
    assert_eq!(idna.data["value"], "xn--bcher-kva.example");
    let repo = ledger
        .append(
            &op,
            &inv,
            create("repository", "https://GitHub.com/Owner/Name.git"),
        )
        .await
        .unwrap();
    assert_eq!(repo.data["value"], "github.com/owner/name");
    assert_eq!(
        ledger
            .append(&op, &inv, create("site", "./local/path"))
            .await
            .unwrap_err()
            .status(),
        400
    );
    // Relations check endpoint types.
    let product = ledger
        .append(&op, &inv, create("product", "  Word   Press "))
        .await
        .unwrap();
    assert_eq!(product.data["value"], "word press");
    let bad = ledger
        .append(
            &op,
            &inv,
            Draft::new(EventKind::TargetRelation, "").with_data(json!({
                "relation": "uses_product", "from": product.id, "to": site.id, "state": "confirmed"
            })),
        )
        .await
        .unwrap_err();
    assert_eq!(bad.status(), 400);
}
