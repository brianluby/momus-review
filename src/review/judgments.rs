//! Change-review judgments: screen / profile / locate for diff mode. Every
//! call is narrow and receives patch evidence.

use anyhow::Result;
use serde_json::{Map, Value, json};

use crate::domain::patch::{first_added_line, parse_hunks, split_hunk};
use crate::domain::policy::{
    BLOCKING_SEVERITY, Dimension, MIN_LOCATION_CONFIDENCE, MIN_META_JUDGE_CONFIDENCE,
    Probabilities, REVIEW_PRIORITY_RUBRIC, ROUTE_SEVERITY, SEVERITY_RUBRIC,
};
use crate::domain::report::{Action, ChangedFile, FileProfile, Finding, Hunk};
use crate::review::context::{self, ContextBudget, ContextDrops};
use crate::review::regions::function_regions;
use crate::review::typesafe::{
    TypeSafeClient, choice, choice_criteria, mechanism_criteria, noul, score, score_criteria,
};
use crate::review::{
    meta,
    strategy::{Screening, Signal},
};

/// `changeTypes` — the diff-file category vocabulary.
const CHANGE_TYPES: [(&str, &str); 6] = [
    ("behavior", "Adds or changes runtime behavior"),
    (
        "interface",
        "Changes an exported API, type, protocol, or data shape",
    ),
    (
        "infrastructure",
        "Changes execution, scheduling, build, or operational plumbing",
    ),
    (
        "observability",
        "Changes events, logging, monitoring, or diagnostics",
    ),
    (
        "refactor",
        "Restructures implementation without intending behavior changes",
    ),
    (
        "routine",
        "A small routine change that fits none of the other categories",
    ),
];

/// Screens one changed file: five `noul` questions, one per dimension.
pub async fn screen_file(
    client: &TypeSafeClient,
    file: &ChangedFile,
    changed_tests: &[ChangedFile],
) -> Result<Screening<ChangedFile>> {
    screen_file_indexed(client, file, changed_tests, None, json!([])).await
}

/// Screen a diff with indexed source signatures and bounded related changed-test context.
pub async fn screen_file_indexed(
    client: &TypeSafeClient,
    file: &ChangedFile,
    changed_tests: &[ChangedFile],
    index: Option<&crate::review::index::RepoIndex>,
    neighbors: Value,
) -> Result<Screening<ChangedFile>> {
    // Same related-test selection as scan mode (`context`): at most 4
    // changed tests, each compacted to its marker lines, never all of them.
    let related_tests = index
        .and_then(|i| i.related_changed_tests(&file.path))
        .map(<[ChangedFile]>::to_vec)
        .unwrap_or_else(|| context::select_related_changed_tests(file, changed_tests));
    // One budget per request: the patch under review first, then its base,
    // then the related tests; whatever does not fit is trimmed and counted.
    let mut budget = ContextBudget::from_env()?;
    let unit = ChangedFile {
        path: file.path.clone(),
        patch: budget.take(&file.patch),
        base: budget.take(&file.base),
    };
    let tests: Vec<ChangedFile> = related_tests
        .iter()
        .map(|test| ChangedFile {
            path: test.path.clone(),
            patch: budget.take(&test.patch),
            base: String::new(),
        })
        .collect();
    let neighbors: Vec<crate::domain::report::SourceFile> =
        serde_json::from_value(neighbors).unwrap_or_default();
    let neighbors: Vec<_> = neighbors
        .into_iter()
        .map(|f| crate::domain::report::SourceFile {
            path: f.path,
            content: budget.take(&f.content),
        })
        .collect();
    let signatures = budget.take(index.map_or("", |i| i.signatures(&file.path)));
    let state = json!({ "file": unit, "changedTests": tests, "neighbors": neighbors, "exportSignatures": signatures });

    let questions = json!({
        "correctness": noul(
            json!({
                "question": "Does file.patch directly support that this change likely introduces incorrect runtime behavior?",
                "compare": ["file.base", "file.patch"],
                "focus": "Concrete behavior, state, data-flow, or async errors introduced by added or modified lines",
                "ignore": ["Style preferences", "Naming concerns", "Unsupported speculation"],
            }),
            json!({
                "true": {
                    "what": "The patch contains a realistic path to a wrong runtime result",
                    "examples": ["A condition now handles the opposite case", "A value is written to the wrong field"],
                },
                "false": {
                    "what": "The patch is correct, non-behavioral, or lacks direct evidence of a bug",
                    "examples": ["Formatting only", "A refactor that preserves data flow"],
                },
            }),
        ),
        "security": noul(
            json!({
                "question": "Does file.patch directly support that this change introduces or weakens a security boundary?",
                "inspect": "file.patch",
                "focus": "Authorization, injection, secret exposure, trust boundaries, and unsafe defaults",
            }),
            json!({
                "true": {
                    "what": "The patch creates a concrete path around a security control or into an unsafe sink",
                    "examples": ["An authorization check is removed", "Untrusted input reaches command execution"],
                },
                "false": {
                    "what": "No security boundary is weakened by the patch",
                    "not_for": "Code that merely uses security-related names",
                },
            }),
        ),
        "cryptoSecrets": noul(
            json!({
                "question": "Does file.patch directly support that this change introduces or relies on a cryptographic or secret-management weakness?",
                "inspect": "file.patch",
                "focus": "Weak, missing, or misused cryptography; hardcoded secrets or keys; predictable randomness",
            }),
            json!({
                "true": {
                    "what": "The patch uses cryptography or secrets in a way that weakens the boundary",
                    "examples": ["A new hardcoded key or password", "ECB mode or a predictable IV/nonce", "A fast hash added where a KDF is needed"],
                },
                "false": {
                    "what": "Cryptography and secret handling appear appropriate, or the patch does none",
                    "not_for": "Mere use of cryptographic APIs",
                },
            }),
        ),
        "misconfig": noul(
            json!({
                "question": "Does file.patch directly support that this change introduces a security-relevant misconfiguration?",
                "inspect": "file.patch",
                "focus": "Missing security headers, permissive CORS, debug or stack-trace output, directory listing, default or empty credentials, verbose errors",
            }),
            json!({
                "true": {
                    "what": "The patch creates, or fails to tighten, an avoidable exposure",
                    "examples": ["Access-Control-Allow-Origin: * added to an authenticated endpoint", "Debug or verbose error output left enabled", "A default or empty password fallback"],
                },
                "false": {
                    "what": "Security-relevant configuration appears locked down",
                    "not_for": "Configuration that is merely unusual or non-security",
                },
            }),
        ),
        "reliability": noul(
            json!({
                "question": "Does file.patch directly support that this change can crash, race, leak, deadlock, or recover poorly?",
                "inspect": "file.patch",
                "focus": "Realistic resource, concurrency, cancellation, and failure paths",
            }),
            json!({
                "true": {
                    "what": "A changed path can lose work, leak resources, hang, crash, or leave inconsistent state",
                    "examples": ["Cleanup is skipped after failure", "Concurrent work updates shared state unsafely"],
                },
                "false": { "what": "The patch preserves safe lifecycle and failure handling" },
            }),
        ),
        "compatibility": noul(
            json!({
                "question": "Does file.patch directly support that this change can break an existing caller, format, protocol, or public behavior?",
                "inspect": "file.patch",
                "focus": "Externally observed contracts rather than internal implementation details",
            }),
            json!({
                "true": {
                    "what": "An existing consumer can fail because a contract changed without a safe migration",
                    "examples": ["A required field is removed", "A persisted value changes meaning"],
                },
                "false": { "what": "The changed contract remains compatible or is entirely internal" },
            }),
        ),
        "testGap": noul(
            json!({
                "question": "Does file.patch change important behavior without adequate targeted evidence in changedTests?",
                "compare": ["file.patch", "changedTests"],
                "focus": "New branches, boundaries, failure paths, and component interactions",
            }),
            json!({
                "true": {
                    "what": "Important changed behavior has no targeted changed test",
                    "examples": ["A new failure branch has no assertion", "A protocol change lacks a compatibility test"],
                },
                "false": {
                    "what": "Changed tests exercise the important behavior, or the patch is non-behavioral",
                    "examples": ["A focused regression test covers the branch", "Documentation-only change"],
                },
            }),
        ),
    });

    let response = client.system_one(state, questions).await?;
    let security = response
        .noul("security")?
        .max(response.noul("cryptoSecrets")?)
        .max(response.noul("misconfig")?);
    let probabilities = Probabilities::from([
        (Dimension::Correctness, response.noul("correctness")?),
        (Dimension::Security, security),
        (Dimension::Reliability, response.noul("reliability")?),
        (Dimension::Compatibility, response.noul("compatibility")?),
        (Dimension::TestGap, response.noul("testGap")?),
    ]);

    Ok(Screening {
        file: file.clone(),
        probabilities,
        dropped: budget.drops,
    })
}

/// Profiles a changed file: category + review priority. Returns the profile
/// plus context its budget could not fit (`Screening.dropped` convention).
pub async fn profile_file(
    client: &TypeSafeClient,
    file: &ChangedFile,
    screening_probabilities: &Probabilities,
) -> Result<(FileProfile, ContextDrops)> {
    profile_file_capped(client, file, screening_probabilities, ContextBudget::from_env()?.cap()).await
}

async fn profile_file_capped(
    client: &TypeSafeClient,
    file: &ChangedFile,
    screening_probabilities: &Probabilities,
    cap: usize,
) -> Result<(FileProfile, ContextDrops)> {
    // Same budget order as screening: the patch under review first, then its
    // base; whatever does not fit is trimmed and counted, never sent.
    let mut budget = ContextBudget::with_cap(cap);
    let unit = ChangedFile {
        path: file.path.clone(),
        patch: budget.take(&file.patch),
        base: budget.take(&file.base),
    };
    let state = json!({ "file": unit, "screeningProbabilities": screening_probabilities });
    let questions = json!({
        "category": choice(
            json!({ "question": "Which category best describes file.patch?", "focus": "Primary purpose of the change" }),
            choice_criteria(&CHANGE_TYPES),
        ),
        "reviewPriority": score(
            Value::String("Rate how closely a human should review file.patch, considering the code and screeningProbabilities.".into()),
            score_criteria(&REVIEW_PRIORITY_RUBRIC),
        ),
    });

    let response = client.system_one(state, questions).await?;
    let (category, category_confidence) = response.choice("category")?;
    let (review_priority, review_priority_confidence) = response.score("reviewPriority")?;

    Ok((
        FileProfile {
            file: file.path.to_string(),
            category,
            category_confidence,
            review_priority,
            review_priority_confidence,
        },
        budget.drops,
    ))
}

/// A hunk with more new-side lines than this is split before evidence
/// selection (the same size as codebase mode's evidence regions and the
/// chunks of an untracked file), so the chosen piece, and the finding's
/// line, sit near the code instead of at the start of a large hunk.
const MAX_EVIDENCE_LINES: usize = 80;

/// The evidence candidates for a changed file: its hunks, with each large
/// one split at declaration boundaries (`regions::function_regions` over the
/// hunk's new-side text), or into `MAX_EVIDENCE_LINES` windows where it has
/// none. A newly added file is one hunk, so this is what keeps its findings
/// off line 1.
fn candidate_hunks(file: &ChangedFile) -> Vec<Hunk> {
    let mut candidates = Vec::new();
    for hunk in parse_hunks(&file.patch) {
        let new_side: Vec<&str> = hunk
            .patch
            .split('\n')
            .skip(1)
            .filter(|line| line.starts_with(' ') || line.starts_with('+'))
            .map(|line| &line[1..])
            .collect();
        if new_side.len() <= MAX_EVIDENCE_LINES {
            candidates.push(hunk);
            continue;
        }
        let cuts: Vec<usize> =
            function_regions(&new_side.join("\n"), &file.path, MAX_EVIDENCE_LINES)
                .iter()
                .skip(1)
                .map(|region| hunk.start_line + region.start_line - 1)
                .collect();
        candidates.extend(split_hunk(&hunk, &cuts));
    }
    for (index, hunk) in candidates.iter_mut().enumerate() {
        hunk.id = format!("hunk_{}", index + 1);
    }
    candidates
}

/// Split candidates into evidence-selection batches, each under one request
/// budget. Ids and line numbers stay global across batches; a single hunk
/// larger than a whole request is trimmed and counted, never sent whole.
fn evidence_batches(hunks: &[Hunk], cap: usize) -> (Vec<Vec<Hunk>>, ContextDrops) {
    let mut batches: Vec<Vec<Hunk>> = Vec::new();
    let mut drops = ContextDrops::default();
    let mut budget = ContextBudget::with_cap(cap);
    let mut batch: Vec<Hunk> = Vec::new();
    for hunk in hunks {
        if !batch.is_empty() && !budget.fits(&hunk.patch) {
            batches.push(std::mem::take(&mut batch));
            drops = drops + std::mem::take(&mut budget.drops);
            budget = ContextBudget::with_cap(cap);
        }
        let patch = budget.take(&hunk.patch);
        batch.push(Hunk {
            id: hunk.id.clone(),
            start_line: hunk.start_line,
            patch,
        });
    }
    if !batch.is_empty() {
        batches.push(batch);
        drops = drops + budget.drops;
    }
    (batches, drops)
}

/// Locates, classifies, scores, and routes a signals from a changed file.
/// Also returns the context its evidence and meta-judge budgets could not fit.
pub async fn locate_signal(
    client: &TypeSafeClient,
    signal: &Signal<ChangedFile>,
) -> Result<(Option<Finding>, ContextDrops)> {
    locate_signal_capped(client, signal, ContextBudget::from_env()?.cap()).await
}

async fn locate_signal_capped(
    client: &TypeSafeClient,
    signal: &Signal<ChangedFile>,
    cap: usize,
) -> Result<(Option<Finding>, ContextDrops)> {
    let hunks = candidate_hunks(&signal.file);
    if hunks.is_empty() {
        return Ok((None, ContextDrops::default()));
    }
    let (batches, mut drops) = evidence_batches(&hunks, cap);

    let suspected_concern = json!({
        "dimension": signal.dimension,
        "definition": signal.dimension.definition(),
    });

    // 1. Evidence: pick the strongest hunk across budget-sized batches, so
    //    late-file candidates are never silently unreviewable.
    let mut best: Option<(String, f64)> = None;
    for batch in &batches {
        let mut criteria = Map::new();
        for hunk in batch {
            criteria.insert(
                hunk.id.clone(),
                Value::String(format!(
                    "Candidate beginning at changed-file line {}",
                    hunk.start_line
                )),
            );
        }
        criteria.insert(
            "noMatch".to_string(),
            Value::String("No candidate hunk directly supports the suspected concern".to_string()),
        );
        let location = client
            .system_one(
                json!({
                    "file": signal.file.path.to_string(),
                    "suspectedConcern": {
                        "dimension": signal.dimension,
                        "definition": signal.dimension.definition(),
                        "screeningProbability": signal.probability,
                    },
                    "candidateHunks": batch,
                }),
                json!({
                    "evidence": choice(
                        json!({
                            "question": "Which candidate hunk provides the strongest direct evidence for suspectedConcern?",
                            "fallback": "Select noMatch when no hunk provides sufficient evidence",
                        }),
                        Value::Object(criteria),
                    ),
                }),
            )
            .await?;
        let (selected_id, selected_confidence) = location.choice("evidence")?;
        if selected_id == "noMatch" || selected_confidence < MIN_LOCATION_CONFIDENCE {
            continue;
        }
        if best.as_ref().is_none_or(|(_, confidence)| selected_confidence > *confidence)
            && batch.iter().any(|h| h.id == selected_id)
        {
            best = Some((selected_id, selected_confidence));
        }
    }
    let Some((selected_id, selected_confidence)) = best else {
        return Ok((None, drops));
    };
    // The original hunk drives published evidence and line anchoring; the
    // batch's bounded copy serves only request payloads.
    let hunk = hunks
        .iter()
        .find(|h| h.id == selected_id)
        .expect("selected id came from a batch of these hunks");
    let request_hunk = Hunk {
        id: hunk.id.clone(),
        start_line: hunk.start_line,
        // Same deterministic trim as the batch copy; its overflow is already
        // counted in the batching drops.
        patch: hunk.patch.chars().take(cap).collect(),
    };

    // 2. Mechanism: classify the concern (noIssue kills it).
    let classification = client
        .system_one(
            json!({
                "file": signal.file.path.to_string(),
                "suspectedConcern": suspected_concern,
                "selectedEvidence": request_hunk,
            }),
            json!({
                "mechanism": choice(
                    Value::String("Which mechanism best describes the suspected concern supported by selectedEvidence?".into()),
                    mechanism_criteria(&signal.file.path, signal.dimension),
                ),
            }),
        )
        .await?;
    let (mechanism, mechanism_confidence) = classification.choice("mechanism")?;
    if mechanism == "noIssue" {
        return Ok((None, drops));
    }

    // 3. Severity: score the production impact.
    let impact = client
        .system_one(
            json!({
                "file": signal.file.path.to_string(),
                "suspectedConcern": suspected_concern,
                "selectedEvidence": request_hunk,
            }),
            json!({
                "severity": score(
                    Value::String("Assuming selectedEvidence exhibits suspectedConcern, rate the likely production impact.".into()),
                    score_criteria(&SEVERITY_RUBRIC),
                ),
            }),
        )
        .await?;
    let (severity, severity_confidence) = impact.score("severity")?;

    // 5. Meta-judge: a second skeptical pass kills unsupported claims. The
    //    hunk takes the budget first, then the base; overflow is counted.
    // The hunk's trim is already counted in the batching drops; the meta
    // budget only accounts for the base taking what the hunk left.
    let mut meta_budget = ContextBudget::with_cap(cap);
    meta_budget.take(&hunk.patch);
    meta_budget.drops = ContextDrops::default();
    let evidence = json!({
        "hunk": request_hunk,
        "base": meta_budget.take(&signal.file.base),
    });
    drops = drops + meta_budget.drops;
    if meta::judge(client, signal.dimension, &mechanism, &evidence).await?
        < MIN_META_JUDGE_CONFIDENCE
    {
        return Ok((None, drops));
    }

    // 6. Route: assign an owner only above the routing threshold.
    let mut owner = None;
    let mut owner_confidence = None;
    if severity >= ROUTE_SEVERITY {
        let routing = client
            .system_one(
                json!({
                    "file": signal.file.path.to_string(),
                    "concern": {
                        "dimension": signal.dimension,
                        "mechanism": mechanism.clone(),
                        "severity": severity,
                    },
                    "selectedEvidence": request_hunk,
                }),
                json!({
                    "owner": choice(
                        Value::String("Which reviewer is best suited to investigate this concern?".into()),
                        choice_criteria(crate::domain::policy::OWNERS.as_slice()),
                    ),
                }),
            )
            .await?;
        let (o, oc) = routing.choice("owner")?;
        owner = Some(o);
        owner_confidence = Some(oc);
    }

    let action = if severity >= BLOCKING_SEVERITY {
        Action::RequestChanges
    } else {
        Action::Comment
    };

    Ok((Some(Finding {
        file: signal.file.path.to_string(),
        // The first changed line, not the hunk's leading context: what a
        // reader (and a PR review comment) should land on.
        line: first_added_line(hunk),
        dimension: signal.dimension,
        probability: signal.probability,
        location_confidence: selected_confidence,
        mechanism,
        mechanism_confidence,
        severity,
        severity_confidence,
        owner,
        owner_confidence,
        action,
        evidence: hunk.patch.clone(),
        ..Default::default()
    }), drops))
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::patch::first_added_line;

    fn new_file(path: &str, content: &str) -> ChangedFile {
        let lines: Vec<&str> = content.split('\n').collect();
        let body: String = lines.iter().map(|l| format!("\n+{l}")).collect();
        ChangedFile {
            path: path.into(),
            patch: format!("@@ -0,0 +1,{} @@{body}", lines.len()),
            base: String::new(),
        }
    }

    /// A loopback stub that records request bodies and answers every question
    /// type; `choice` picks the first non-sentinel criterion, `noul` says 0.9.
    async fn answering_stub() -> (String, std::sync::Arc<std::sync::Mutex<Vec<Value>>>) {
        use axum::{Json, Router, routing::post};
        let bodies: std::sync::Arc<std::sync::Mutex<Vec<Value>>> = std::sync::Arc::default();
        let sink = bodies.clone();
        let app = Router::new().route(
            "/v1/systemone",
            post(move |Json(body): Json<Value>| {
                let sink = sink.clone();
                async move {
                    sink.lock().unwrap().push(body.clone());
                    let mut answers = Map::new();
                    for (id, question) in body["questions"].as_object().unwrap() {
                        let answer = match question["type"].as_str().unwrap() {
                            "noul" => json!({ "noul": 0.9 }),
                            "score" => json!({ "score": 1.0, "confidence": 0.9 }),
                            "choice" => {
                                let label = question["criteria"]
                                    .as_object()
                                    .unwrap()
                                    .keys()
                                    .find(|k| {
                                        !matches!(k.as_str(), "noMatch" | "noIssue" | "noSuggestion")
                                    })
                                    .unwrap();
                                json!({ "choice": label, "confidence": 0.9 })
                            }
                            other => panic!("unexpected question type {other}"),
                        };
                        answers.insert(id.clone(), answer);
                    }
                    Json(json!({ "model": "stub", "answers": answers }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, bodies)
    }

    fn signal(file: ChangedFile) -> Signal<ChangedFile> {
        Signal {
            file,
            dimension: crate::domain::policy::Dimension::Correctness,
            probability: 0.9,
        }
    }

    /// A profile request trims patch then base under the injected budget and
    /// reports what it dropped.
    #[tokio::test]
    async fn profile_request_is_bounded_and_drops_are_counted() {
        let (url, bodies) = answering_stub().await;
        let client = TypeSafeClient::for_test(&url);
        let file = ChangedFile {
            path: "src/big.rs".into(),
            patch: format!("@@ -0,0 +1,1 @@\n+{}", "p".repeat(500)),
            base: "b".repeat(400),
        };
        let (profile, drops) = profile_file_capped(&client, &file, &Probabilities::new(), 300)
            .await
            .unwrap();
        assert_eq!(profile.file, "src/big.rs");
        let requests = bodies.lock().unwrap();
        assert_eq!(requests.len(), 1);
        let sent = &requests[0]["state"]["file"];
        assert_eq!(sent["patch"].as_str().unwrap().chars().count(), 300);
        assert_eq!(sent["base"], "");
        assert_eq!(
            drops,
            ContextDrops {
                chars: (file.patch.chars().count() - 300) + 400,
                items: 2,
            }
        );
    }

    /// Candidates beyond one budget go out in several evidence requests with
    /// their global ids intact; the strongest selection wins across batches.
    #[tokio::test]
    async fn overflowing_candidates_are_batched_and_all_considered() {
        let (url, bodies) = answering_stub().await;
        let client = TypeSafeClient::for_test(&url);
        let body: String = (1..=200).map(|i| format!("echo {i}")).collect::<Vec<_>>().join("\n");
        let (finding, drops) =
            locate_signal_capped(&client, &signal(new_file("deploy.sh", &body)), 1_000)
                .await
                .unwrap();
        let finding = finding.expect("a hunk is selected");
        assert_eq!(finding.file, "deploy.sh");
        let requests = bodies.lock().unwrap();
        let evidence: Vec<&Value> = requests
            .iter()
            .filter(|b| b["questions"]["evidence"].is_object())
            .collect();
        assert!(evidence.len() > 1, "candidates were batched: {}", evidence.len());
        let mut ids: Vec<String> = Vec::new();
        for request in &evidence {
            let candidates = request["state"]["candidateHunks"].as_array().unwrap();
            let total: usize = candidates
                .iter()
                .map(|h| h["patch"].as_str().unwrap().chars().count())
                .sum();
            assert!(total <= 1_000, "batch over budget: {total}");
            ids.extend(candidates.iter().map(|h| h["id"].as_str().unwrap().to_string()));
        }
        assert_eq!(ids, ["hunk_1", "hunk_2", "hunk_3"], "every candidate was sent once, in order");
        assert_eq!(drops, ContextDrops::default(), "batching trims nothing");
        // The meta-judge's hunk + base share one request budget.
        let meta = requests
            .iter()
            .find(|b| b["questions"]["supported"].is_object())
            .expect("meta-judge ran");
        let evidence = &meta["state"]["selectedEvidence"];
        let total = evidence["hunk"]["patch"].as_str().unwrap().chars().count()
            + evidence["base"].as_str().unwrap().chars().count();
        assert!(total <= 1_000, "meta evidence over budget: {total}");
    }

    /// The meta-judge receives at most one budget of hunk + base; the base
    /// overflow is counted, and the finding keeps the full hunk as evidence.
    #[tokio::test]
    async fn meta_judge_base_is_bounded_and_its_drops_reach_the_finding() {
        let (url, bodies) = answering_stub().await;
        let client = TypeSafeClient::for_test(&url);
        let mut file = new_file("src/a.rs", "fn a() { risky(); }");
        file.base = "b".repeat(10_000);
        let hunk_chars = candidate_hunks(&file)[0].patch.chars().count();
        let (finding, drops) = locate_signal_capped(&client, &signal(file), 1_000)
            .await
            .unwrap();
        let finding = finding.expect("a finding survives the meta-judge");
        let requests = bodies.lock().unwrap();
        let meta = requests
            .iter()
            .find(|b| b["questions"]["supported"].is_object())
            .expect("meta-judge ran");
        let evidence = &meta["state"]["selectedEvidence"];
        assert_eq!(evidence["hunk"]["patch"].as_str().unwrap().chars().count(), hunk_chars);
        assert_eq!(
            evidence["base"].as_str().unwrap().chars().count(),
            1_000 - hunk_chars
        );
        assert_eq!(
            drops,
            ContextDrops { chars: 10_000 - (1_000 - hunk_chars), items: 1 }
        );
        assert_eq!(finding.evidence.chars().count(), hunk_chars, "finding evidence stays whole");
    }

    /// A single hunk larger than a whole request is trimmed in every request
    /// payload and the trim is counted, but the published finding keeps the
    /// original full patch as evidence.
    #[tokio::test]
    async fn an_oversized_single_hunk_is_trimmed_and_counted() {
        let (url, bodies) = answering_stub().await;
        let client = TypeSafeClient::for_test(&url);
        let file = new_file("src/a.rs", &"x".repeat(2_000));
        let original = candidate_hunks(&file)[0].patch.clone();
        let total = original.chars().count();
        let (finding, drops) = locate_signal_capped(&client, &signal(file), 500).await.unwrap();
        let finding = finding.expect("the trimmed hunk is still selected");
        assert_eq!(drops.chars, total - 500);
        assert!(drops.items >= 1);
        assert_eq!(finding.evidence, original, "published evidence stays whole");
        let requests = bodies.lock().unwrap();
        let evidence = requests
            .iter()
            .find(|b| b["questions"]["evidence"].is_object())
            .unwrap();
        let sent = evidence["state"]["candidateHunks"][0]["patch"].as_str().unwrap();
        assert_eq!(sent.chars().count(), 500);
        for request in requests.iter().filter(|b| b["state"]["selectedEvidence"].is_object()) {
            let sent = &request["state"]["selectedEvidence"];
            let patch = sent["patch"].as_str().or_else(|| sent["hunk"]["patch"].as_str()).unwrap();
            assert!(patch.chars().count() <= 500, "request evidence over cap");
        }
    }

    #[test]
    fn a_large_new_rust_file_offers_one_candidate_per_declaration() {
        // Two 60-line functions: 120 lines, one hunk, over the evidence cap.
        let func = |name: &str| {
            let body: String = (0..58).map(|i| format!("    let _{i} = {i};\n")).collect();
            format!("fn {name}() {{\n{body}}}")
        };
        let file = new_file(
            "src/lib.rs",
            &format!("{}\n{}", func("alpha"), func("beta")),
        );
        let candidates = candidate_hunks(&file);
        let anchors: Vec<usize> = candidates.iter().map(first_added_line).collect();
        assert_eq!(
            anchors,
            [1, 61],
            "one piece per function, anchored on its fn line"
        );
        assert!(
            candidates[1]
                .patch
                .lines()
                .nth(1)
                .unwrap()
                .starts_with("+fn beta")
        );
        let ids: Vec<&str> = candidates.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(ids, ["hunk_1", "hunk_2"]);
    }

    #[test]
    fn a_large_declaration_free_file_splits_into_windows() {
        let content: String = (1..=200)
            .map(|i| format!("echo {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let candidates = candidate_hunks(&new_file("deploy.sh", &content));
        let anchors: Vec<usize> = candidates.iter().map(first_added_line).collect();
        assert_eq!(anchors, [1, 81, 161]);
    }

    #[test]
    fn small_hunks_are_unchanged() {
        let file = ChangedFile {
            path: "src/a.rs".into(),
            patch: "@@ -1,2 +1,3 @@\n a\n+b\n c\n@@ -40,1 +41,1 @@\n-x\n+y".into(),
            base: String::new(),
        };
        let candidates = candidate_hunks(&file);
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].patch, parse_hunks(&file.patch)[0].patch);
        assert_eq!(candidates[1].id, "hunk_2");
    }
}
