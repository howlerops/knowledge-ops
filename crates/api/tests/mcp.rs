#![allow(clippy::unwrap_used)]
mod common;

use axum::http::StatusCode;
use common::*;
use ko_kernel::{
    Actor, AgentId, BranchName, Cause, Claim, ClaimKind, ClaimObject, ClaimStatus, LogOdds, Record,
    ScopeKind, Source, SourceContent, SourceId, SourceKind,
};
use ko_store::Ref;
use serde_json::{Value, json};

fn rpc(id: Value, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

/// Knowledge nodes (claims and sources) in a search result; interviews are metadata.
fn knowledge(res: &Value) -> Vec<Value> {
    res["structuredContent"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["type"] == "Claim" || n["type"] == "Source")
        .cloned()
        .collect()
}

fn texts(result: &Value) -> Vec<String> {
    result["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["text"].as_str().unwrap().to_owned())
        .collect()
}

async fn acme_node(w: &World, token: &str) -> String {
    let r = w.get("/v1/search?q=Acme&limit=20", token).await;
    r.json()["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["type"] == "Company")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn mcp_initialize_list_call() {
    let w = World::new();
    let f = w.tenant("acme").await;
    let (ann_id, ann) = w.member(&f, "Ann", None, &["member"]).await;
    w.tenant_claim(
        &f,
        ann_id,
        "Acme pays net 30.",
        claim("payment_terms", "net30", "Acme pays net 30."),
    )
    .await;
    let t = ann.as_str();

    let r = w.rpc(t, rpc(json!(1), "initialize", json!({ "protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": { "name": "t", "version": "0" } }))).await;
    assert_eq!(r.status, StatusCode::OK);
    let v = r.json();
    assert_eq!(v["jsonrpc"], "2.0");
    assert_eq!(v["id"], 1);
    assert_eq!(v["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(v["result"]["capabilities"], json!({ "tools": {} }));
    assert!(v["result"]["serverInfo"]["name"].is_string());

    // Notifications get 202 and no body.
    let r = w
        .rpc(
            t,
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    assert!(r.body.is_empty());

    let r = w.rpc(t, rpc(json!("abc"), "ping", Value::Null)).await;
    assert_eq!(r.json()["id"], "abc");
    assert_eq!(r.json()["result"], json!({}));

    let r = w.rpc(t, rpc(json!(2), "tools/list", json!({}))).await;
    let tools = r.json()["result"]["tools"].as_array().unwrap().clone();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        vec![
            "ask",
            "search",
            "get_node",
            "list_conflicts",
            "propose_claim",
            "list_files",
            "read_file",
            "attach_file",
            "list_skills",
            "run_skill",
            "inbox",
            "save_document",
            "save_image"
        ]
    );
    for tool in &tools {
        assert_eq!(tool["inputSchema"]["type"], "object");
        assert!(tool["description"].is_string());
    }

    // JSON-RPC errors: unknown method, malformed request, bad JSON, batch, unknown tool.
    let r = w.rpc(t, rpc(json!(3), "resources/list", json!({}))).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["error"]["code"], -32601);
    assert_eq!(r.json()["id"], 3);
    let r = w.rpc(t, json!({ "foo": 1 })).await;
    assert_eq!(r.json()["error"]["code"], -32600);
    assert_eq!(r.json()["id"], Value::Null);
    let r = w
        .rpc(t, json!({ "jsonrpc": "1.0", "id": 4, "method": "ping" }))
        .await;
    assert_eq!(r.json()["error"]["code"], -32600);
    assert_eq!(r.json()["id"], 4);
    let r = w.rpc(t, json!([rpc(json!(1), "ping", json!({}))])).await;
    assert_eq!(r.json()["error"]["code"], -32600);
    let response = w
        .raw(axum::http::Method::POST, "/mcp", Some(t), None, &[])
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let r = w
        .rpc(
            t,
            rpc(
                json!(5),
                "tools/call",
                json!({ "name": "nope", "arguments": {} }),
            ),
        )
        .await;
    assert_eq!(r.json()["error"]["code"], -32602);

    // search
    let res = w
        .tool(t, "search", json!({ "query": "net 30", "limit": 5 }))
        .await;
    assert_eq!(res["isError"], false);
    let nodes = res["structuredContent"]["nodes"]
        .as_array()
        .unwrap()
        .clone();
    let claim_node = nodes.iter().find(|n| n["type"] == "Claim").unwrap();
    assert_eq!(claim_node["props"]["statement"], "Acme pays net 30.");

    // get_node
    let id = claim_node["id"].as_str().unwrap();
    let res = w.tool(t, "get_node", json!({ "id": id })).await;
    assert_eq!(res["isError"], false);
    assert_eq!(res["structuredContent"]["node"]["id"], id);
    assert!(
        !res["structuredContent"]["edges"]["out"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    // Tool failures are results with isError, not JSON-RPC errors.
    let res = w
        .tool(
            t,
            "get_node",
            json!({ "id": uuid::Uuid::new_v4().to_string() }),
        )
        .await;
    assert_eq!(res["isError"], true);
    assert_eq!(texts(&res), vec!["node not found"]);
    let res = w.tool(t, "get_node", json!({ "id": "x" })).await;
    assert_eq!(res["isError"], true);
    let res = w.tool(t, "search", json!({})).await;
    assert_eq!(res["isError"], true);

    // list_conflicts: none yet, then one.
    let res = w.tool(t, "list_conflicts", json!({})).await;
    assert_eq!(res["isError"], false);
    assert_eq!(res["structuredContent"]["conflicts"], json!([]));
    w.tenant_claim(
        &f,
        ann_id,
        "Acme pays net 60.",
        claim("payment_terms", "net60", "Acme pays net 60."),
    )
    .await;
    let res = w.tool(t, "list_conflicts", json!({})).await;
    assert_eq!(
        res["structuredContent"]["conflicts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // ask: steps first (as content items), then the cited answer; structuredContent is the Outcome.
    let res = w
        .tool(
            t,
            "ask",
            json!({ "question": "What are Acme's payment terms?" }),
        )
        .await;
    assert_eq!(res["isError"], false);
    let items = texts(&res);
    assert!(items[0].starts_with("ack: "), "{items:?}");
    assert!(items.iter().any(|i| i.starts_with("search: ")));
    let last = items.last().unwrap();
    assert!(
        last.contains("[1]") && last.contains("Citations:"),
        "{last}"
    );
    let answered = &res["structuredContent"]["Answered"];
    assert!(!answered["citations"].as_array().unwrap().is_empty());
    assert!(!answered["open_conflicts"].as_array().unwrap().is_empty());
    let res = w.tool(t, "ask", json!({ "question": "  " })).await;
    assert_eq!(res["isError"], true);
}

#[tokio::test]
async fn mcp_propose_claim_writes_branch_not_main() {
    let w = World::new();
    let f = w.tenant("acme").await;
    let (_, ann) = w.member(&f, "Ann", None, &["member"]).await;
    let (ann_id, _) = (f.admin, ());
    w.tenant_claim(
        &f,
        ann_id,
        "Acme pays net 30.",
        claim("payment_terms", "net30", "Acme pays net 30."),
    )
    .await;
    let admin = f.admin_token.as_str();
    let acme = acme_node(&w, admin).await;
    let agent = uuid::Uuid::new_v4().to_string();
    let args = json!({
        "subject": acme, "predicate": "discount", "value": "12 percent",
        "statement": "Zorblax gets a twelve percent discount."
    });

    let res = w
        .tool_with(
            &ann,
            "propose_claim",
            args.clone(),
            &[("x-agent-id", agent.as_str())],
        )
        .await;
    assert_eq!(res["isError"], false, "{res}");
    let branch = format!("agent/{agent}");
    assert_eq!(res["structuredContent"]["branch"], branch.as_str());
    let claim_id = res["structuredContent"]["claim"]
        .as_str()
        .unwrap()
        .to_owned();

    // Main has nothing from the agent; the branch exists and holds the claim and its source.
    let r = w.get("/v1/search?q=zorblax", admin).await;
    assert!(r.json()["nodes"].as_array().unwrap().is_empty());
    let r = w.get("/v1/branches", admin).await;
    let names: Vec<String> = r.json()["branches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(names.contains(&branch), "{names:?}");
    let r = w.get(&format!("/v1/branches/{branch}/diff"), admin).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let entries = r.json()["entries"].as_array().unwrap().clone();
    let claim_entry = entries
        .iter()
        .find(|e| e["id"] == claim_id.as_str())
        .unwrap();
    assert_eq!(claim_entry["change"], "added");
    assert_eq!(
        claim_entry["after"]["props"]["statement"],
        "Zorblax gets a twelve percent discount."
    );
    assert!(entries.iter().any(|e| e["type"] == "Source"));

    // The commit on the branch is attributed to the agent acting for Ann.
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let sys = rt.system_ctx();
    let store = rt.graph.system_store(&sys).unwrap();
    let log = store
        .log(&sys, &Ref::Branch(BranchName::new(&branch).unwrap()), 1)
        .await
        .unwrap();
    assert!(matches!(&log[0].meta.actor, Actor::Agent { agent: a, .. } if a.to_string() == agent));
    assert!(matches!(&log[0].meta.cause, Cause::Agent(a) if a.to_string() == agent));

    // Without the header the agent id is stable per token; a second call reuses the branch.
    let r1 = w
        .tool(
            &ann,
            "propose_claim",
            json!({ "subject": acme, "predicate": "x", "value": 1, "statement": "One." }),
        )
        .await;
    let r2 = w
        .tool(
            &ann,
            "propose_claim",
            json!({ "subject": acme, "predicate": "y", "value": 2, "statement": "Two." }),
        )
        .await;
    assert_eq!(r1["isError"], false);
    assert_eq!(
        r1["structuredContent"]["branch"],
        r2["structuredContent"]["branch"]
    );
    assert_ne!(r1["structuredContent"]["branch"], branch.as_str());

    // Validation: unknown subject and empty fields are tool errors.
    let res = w.tool(&ann, "propose_claim", json!({ "subject": uuid::Uuid::new_v4().to_string(), "predicate": "p", "value": 1, "statement": "s" })).await;
    assert_eq!(res["isError"], true);
    let res = w
        .tool(
            &ann,
            "propose_claim",
            json!({ "subject": acme, "predicate": "", "value": 1, "statement": "s" }),
        )
        .await;
    assert_eq!(res["isError"], true);
    let r = w
        .rpc(
            &ann,
            rpc(
                json!(1),
                "tools/call",
                json!({ "name": "ask", "arguments": {} }),
            ),
        )
        .await;
    assert_eq!(r.json()["result"]["isError"], true);

    // The graph layer itself refuses an agent write to main.
    let agent_id = AgentId::from_uuid(uuid::Uuid::parse_str(&agent).unwrap());
    let ctx = rt.ctx(Actor::Agent {
        agent: agent_id,
        on_behalf_of: f.admin,
    });
    let view = rt.graph.view(&ctx, &Ref::main()).await.unwrap();
    let scope = view.scope_for(&ScopeKind::Tenant).unwrap();
    let mut tx = rt.graph.tx(&ctx, &BranchName::main()).await.unwrap();
    let src = tx
        .add_source(
            Record::new(Source {
                id: SourceId::new(),
                kind: SourceKind::AgentNote,
                uri: None,
                content: SourceContent::Inline {
                    text: "x".into(),
                    language: "en".into(),
                },
                author: None,
                captured_at: ts(),
            })
            .with_scope(scope),
        )
        .unwrap();
    let subject: ko_kernel::NodeId = acme.parse().unwrap();
    tx.assert_claim(
        Claim {
            id: ko_kernel::ClaimId::new(),
            subject,
            predicate: "p".into(),
            object: ClaimObject::Value(json!(1)),
            statement: "direct".into(),
            kind: ClaimKind::Fact,
            status: ClaimStatus::Active,
            belief: LogOdds::ZERO,
            confidential: false,
            asserted_at: ts(),
        },
        &[src],
        None,
        &[],
    )
    .unwrap();
    let err = tx
        .commit_at(Cause::Agent(agent_id), "direct", vec![src], ts())
        .await
        .unwrap_err();
    assert!(
        matches!(err, ko_graph::GraphError::BranchRequired(_)),
        "{err}"
    );

    // A person with merge rights can review and merge the branch; then main has the claim.
    let r = w
        .post(&format!("/v1/branches/{branch}/merge"), admin, json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let r = w.get("/v1/search?q=zorblax", admin).await;
    let merged = r.json()["nodes"].as_array().unwrap().clone();
    assert_eq!(
        merged.iter().filter(|n| n["type"] == "Claim").count(),
        1,
        "{merged:?}"
    );
    // Members cannot merge.
    let r = w
        .post(
            &format!(
                "/v1/branches/{}/merge",
                r1["structuredContent"]["branch"].as_str().unwrap()
            ),
            &ann,
            json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn mcp_ask_respects_clearance() {
    let w = World::new();
    let f = w.tenant("acme").await;
    // Ann manages Ben; interview claims are tenant-scoped, so only the label stops her.
    let (ann_id, ann) = w.member(&f, "Ann", None, &["member"]).await;
    let (_, ben) = w.member(&f, "Ben", Some(ann_id), &["member"]).await;
    let (_, lea) = w.member(&f, "Lea", None, &["lead"]).await;
    w.tenant_claim(
        &f,
        ann_id,
        "Acme pays net 30.",
        claim("payment_terms", "net30", "Acme pays net 30."),
    )
    .await;
    const SECRET: &str = "Acme gets a secret rebate of 12 percent.";
    w.script_ok(extraction(vec![claim("rebate", "12 percent", SECRET)]));
    w.interview(&ben, "Acme rebate", &[(SECRET, true)]).await;

    // Search and ask over MCP as Ann: nothing restricted comes back, and none reaches the model.
    let res = w.tool(&ann, "search", json!({ "query": "rebate" })).await;
    assert!(knowledge(&res).is_empty(), "{res}");
    assert!(!res.to_string().contains("secret rebate"));
    let res = w
        .tool(&ann, "ask", json!({ "question": "Is there a rebate?" }))
        .await;
    assert!(!res.to_string().contains("secret rebate"), "{res}");
    assert!(
        res["structuredContent"].get("Unanswered").is_some(),
        "{res}"
    );
    let res = w
        .tool(
            &ann,
            "ask",
            json!({ "question": "What are Acme's payment terms and rebate?" }),
        )
        .await;
    assert!(!res.to_string().contains("secret rebate"), "{res}");
    assert!(res["structuredContent"].get("Answered").is_some());
    for req in w.chat.requests() {
        let sent = req
            .messages
            .iter()
            .map(|m| m.content.as_str())
            .collect::<String>();
        if sent.contains("Question: What") {
            assert!(
                !sent.contains("secret rebate"),
                "restricted statement reached the model"
            );
        }
    }
    // Same for an agent acting for Ann with an explicit agent id, and for HTTP.
    let agent = uuid::Uuid::new_v4().to_string();
    let res = w
        .tool_with(
            &ann,
            "search",
            json!({ "query": "rebate" }),
            &[("x-agent-id", agent.as_str())],
        )
        .await;
    assert!(knowledge(&res).is_empty());

    // Cleared people (a lead and the admin) do get it: only the label separates them from
    // Ann, who is no less entitled by scope.
    let res = w.tool(&lea, "search", json!({ "query": "rebate" })).await;
    assert!(
        knowledge(&res)
            .iter()
            .any(|n| n["props"]["statement"] == SECRET),
        "{res}"
    );
    let res = w
        .tool(
            &lea,
            "ask",
            json!({ "question": "What rebate does Acme get?" }),
        )
        .await;
    assert!(res.to_string().contains("secret rebate"), "{res}");
    let res = w
        .tool(&f.admin_token, "search", json!({ "query": "rebate" }))
        .await;
    let nodes = res["structuredContent"]["nodes"]
        .as_array()
        .unwrap()
        .clone();
    assert!(
        nodes.iter().any(|n| n["props"]["statement"] == SECRET),
        "{res}"
    );
    let res = w
        .tool(
            &f.admin_token,
            "ask",
            json!({ "question": "What rebate does Acme get?" }),
        )
        .await;
    assert!(res.to_string().contains("secret rebate"), "{res}");
}
