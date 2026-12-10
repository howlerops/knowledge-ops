#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;

use chrono::DateTime;
use common::{TestDirectory, scim};
use ko_auth::{ManualClock, MemorySessions, ScimError, SessionConfig, SessionStore};
use ko_kernel::{PersonId, TenantId};
use serde_json::{Value, json};

struct Rig {
    dir: Arc<TestDirectory>,
    sessions: MemorySessions,
    scim: ko_auth::Scim,
    tenant: TenantId,
}

fn rig() -> Rig {
    let dir = Arc::new(TestDirectory::default());
    let tenant = dir.add_tenant("corp.example", false);
    let clock = ManualClock::new(DateTime::from_timestamp(1_800_000_000, 0).unwrap());
    let sessions = MemorySessions::new(Arc::new(clock), SessionConfig::default());
    let scim = scim(&dir, &sessions);
    Rig {
        dir,
        sessions,
        scim,
        tenant,
    }
}

fn body(reply: ko_auth::ScimReply) -> Value {
    reply.body.expect("a body")
}

fn user(name: &str) -> Value {
    json!({
        "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
        "userName": name,
        "name": {"givenName": "Lea", "familyName": "Ng"},
        "externalId": "ext-1",
        "active": true,
    })
}

fn pid(v: &Value) -> PersonId {
    v["id"].as_str().unwrap().parse().unwrap()
}

fn patch(ops: Value) -> Value {
    json!({"schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"], "Operations": ops})
}

#[tokio::test]
async fn create_get_and_list_with_filter() {
    let r = rig();
    let created = r
        .scim
        .create_user(r.tenant, &user("Lea@Corp.Example"))
        .await
        .unwrap();
    assert_eq!(created.status, 201);
    let u = body(created);
    assert_eq!(u["userName"], "lea@corp.example");
    assert_eq!(u["displayName"], "Lea Ng");
    assert_eq!(u["externalId"], "ext-1");
    assert_eq!(u["active"], true);
    assert!(
        u["meta"]["location"]
            .as_str()
            .unwrap()
            .starts_with("/scim/v2/Users/")
    );
    let id = u["id"].as_str().unwrap().to_owned();

    let got = body(r.scim.get_user(r.tenant, &id).await.unwrap());
    assert_eq!(got["userName"], "lea@corp.example");

    r.scim
        .create_user(r.tenant, &user("bo@corp.example"))
        .await
        .unwrap();
    let all = body(r.scim.list_users(r.tenant, None, None, None).await.unwrap());
    assert_eq!(all["totalResults"], 2);
    let one = body(
        r.scim
            .list_users(
                r.tenant,
                Some("userName eq \"LEA@corp.example\""),
                None,
                None,
            )
            .await
            .unwrap(),
    );
    assert_eq!(one["totalResults"], 1);
    assert_eq!(one["Resources"][0]["id"], id);
    let none = body(
        r.scim
            .list_users(
                r.tenant,
                Some("userName eq \"nobody@corp.example\""),
                None,
                None,
            )
            .await
            .unwrap(),
    );
    assert_eq!(none["totalResults"], 0);
    assert_eq!(none["Resources"], json!([]));
    // Paging.
    let page = body(
        r.scim
            .list_users(r.tenant, None, Some(2), Some(1))
            .await
            .unwrap(),
    );
    assert_eq!(page["totalResults"], 2);
    assert_eq!(page["startIndex"], 2);
    assert_eq!(page["itemsPerPage"], 1);
}

#[tokio::test]
async fn bad_requests_are_scim_errors() {
    let r = rig();
    r.scim
        .create_user(r.tenant, &user("lea@corp.example"))
        .await
        .unwrap();
    let dup = r
        .scim
        .create_user(r.tenant, &user("LEA@corp.example"))
        .await
        .unwrap_err();
    assert_eq!((dup.status, dup.scim_type), (409, Some("uniqueness")));
    for bad in [
        json!({}),
        json!({"userName": "not-an-email"}),
        json!({"userName": "a b@c.d"}),
    ] {
        let e = r.scim.create_user(r.tenant, &bad).await.unwrap_err();
        assert_eq!(e.status, 400, "{bad}");
    }
    let e = r
        .scim
        .list_users(r.tenant, Some("userName co \"lea\""), None, None)
        .await
        .unwrap_err();
    assert_eq!((e.status, e.scim_type), (400, Some("invalidFilter")));
    assert_eq!(
        r.scim
            .get_user(r.tenant, "not-a-uuid")
            .await
            .unwrap_err()
            .status,
        404
    );
    assert_eq!(
        r.scim
            .get_user(r.tenant, &PersonId::new().to_string())
            .await
            .unwrap_err(),
        ScimError::not_found()
    );
    // Error body shape.
    let b = ScimError::not_found().body();
    assert_eq!(b["status"], "404");
    assert!(b["schemas"][0].as_str().unwrap().ends_with("Error"));
}

#[tokio::test]
async fn patch_active_false_deactivates_and_revokes_sessions() {
    let r = rig();
    let u = body(
        r.scim
            .create_user(r.tenant, &user("lea@corp.example"))
            .await
            .unwrap(),
    );
    let person = pid(&u);
    let session = r.sessions.create(r.tenant, person).await.unwrap();
    let other = r.sessions.create(r.tenant, PersonId::new()).await.unwrap();

    // The shape Okta sends: no path, an object value.
    let out = body(
        r.scim
            .patch_user(
                r.tenant,
                &person.to_string(),
                &patch(json!([{"op": "replace", "value": {"active": false}}])),
            )
            .await
            .unwrap(),
    );
    assert_eq!(out["active"], false);
    assert!(r.sessions.get(&session).await.unwrap().is_none());
    assert!(r.sessions.get(&other).await.unwrap().is_some());

    // The shape Entra sends: a path and a string.
    let s2 = r.sessions.create(r.tenant, person).await.unwrap();
    let out = body(
        r.scim
            .patch_user(
                r.tenant,
                &person.to_string(),
                &patch(json!([{"op": "Replace", "path": "active", "value": "True"}])),
            )
            .await
            .unwrap(),
    );
    assert_eq!(out["active"], true);
    assert!(r.sessions.get(&s2).await.unwrap().is_some());
    let s3 = r.sessions.create(r.tenant, person).await.unwrap();
    body(
        r.scim
            .patch_user(
                r.tenant,
                &person.to_string(),
                &patch(json!([{"op": "Replace", "path": "active", "value": "False"}])),
            )
            .await
            .unwrap(),
    );
    assert!(r.sessions.get(&s2).await.unwrap().is_none());
    assert!(r.sessions.get(&s3).await.unwrap().is_none());
}

#[tokio::test]
async fn patch_validation() {
    let r = rig();
    let u = body(
        r.scim
            .create_user(r.tenant, &user("lea@corp.example"))
            .await
            .unwrap(),
    );
    let id = u["id"].as_str().unwrap();
    let e = r
        .scim
        .patch_user(
            r.tenant,
            id,
            &patch(json!([{"op": "replace", "path": "active", "value": "maybe"}])),
        )
        .await
        .unwrap_err();
    assert_eq!(e.status, 400);
    let e = r
        .scim
        .patch_user(r.tenant, id, &patch(json!([{"op": "frobnicate"}])))
        .await
        .unwrap_err();
    assert_eq!(e.status, 400);
    let e = r
        .scim
        .patch_user(r.tenant, id, &json!({}))
        .await
        .unwrap_err();
    assert_eq!(e.status, 400);
    // The email cannot be taken over through PATCH or PUT.
    let e = r
        .scim
        .patch_user(
            r.tenant,
            id,
            &patch(json!([{"op": "replace", "path": "userName", "value": "boss@corp.example"}])),
        )
        .await
        .unwrap_err();
    assert_eq!(e.scim_type, Some("mutability"));
    let e = r
        .scim
        .replace_user(r.tenant, id, &user("boss@corp.example"))
        .await
        .unwrap_err();
    assert_eq!(e.scim_type, Some("mutability"));
    // Display name through PATCH and PUT.
    let out = body(
        r.scim
            .patch_user(
                r.tenant,
                id,
                &patch(json!([{"op": "replace", "path": "displayName", "value": "L. Ng"}])),
            )
            .await
            .unwrap(),
    );
    assert_eq!(out["displayName"], "L. Ng");
    let mut put = user("lea@corp.example");
    put["displayName"] = json!("Lea N.");
    let out = body(r.scim.replace_user(r.tenant, id, &put).await.unwrap());
    assert_eq!(out["displayName"], "Lea N.");
    assert_eq!(out["active"], true);
}

#[tokio::test]
async fn put_without_active_does_not_reactivate() {
    let r = rig();
    let u = body(
        r.scim
            .create_user(r.tenant, &user("lea@corp.example"))
            .await
            .unwrap(),
    );
    let id = u["id"].as_str().unwrap();
    r.scim
        .patch_user(
            r.tenant,
            id,
            &patch(json!([{"op": "replace", "path": "active", "value": false}])),
        )
        .await
        .unwrap();
    let out = body(
        r.scim
            .replace_user(
                r.tenant,
                id,
                &json!({"userName": "lea@corp.example", "displayName": "Lea"}),
            )
            .await
            .unwrap(),
    );
    assert_eq!(out["active"], false);
}

#[tokio::test]
async fn delete_removes_revokes_and_can_be_recreated() {
    let r = rig();
    let u = body(
        r.scim
            .create_user(r.tenant, &user("lea@corp.example"))
            .await
            .unwrap(),
    );
    let person = pid(&u);
    let session = r.sessions.create(r.tenant, person).await.unwrap();

    let gone = r
        .scim
        .delete_user(r.tenant, &person.to_string())
        .await
        .unwrap();
    assert_eq!((gone.status, gone.body), (204, None));
    assert!(r.sessions.get(&session).await.unwrap().is_none());
    assert_eq!(
        r.scim
            .get_user(r.tenant, &person.to_string())
            .await
            .unwrap_err()
            .status,
        404
    );
    let all = body(r.scim.list_users(r.tenant, None, None, None).await.unwrap());
    assert_eq!(all["totalResults"], 0);
    assert_eq!(
        r.scim
            .delete_user(r.tenant, &person.to_string())
            .await
            .unwrap_err()
            .status,
        404
    );

    // The same email later is the same person again.
    let back = body(
        r.scim
            .create_user(r.tenant, &user("lea@corp.example"))
            .await
            .unwrap(),
    );
    assert_eq!(pid(&back), person);
}

#[tokio::test]
async fn groups_map_to_roles_and_teams_and_back() {
    let r = rig();
    let lea = pid(&body(
        r.scim
            .create_user(r.tenant, &user("lea@corp.example"))
            .await
            .unwrap(),
    ));
    let bo = pid(&body(
        r.scim
            .create_user(r.tenant, &user("bo@corp.example"))
            .await
            .unwrap(),
    ));
    assert_eq!(r.dir.roles_of(r.tenant, lea).len(), 1); // member

    // A group named like a role grants the role; any other name is a team.
    let admins = body(
        r.scim
            .create_group(
                r.tenant,
                &json!({"displayName": "Admin", "members": [{"value": lea.to_string()}]}),
            )
            .await
            .unwrap(),
    );
    let eng = body(
        r.scim
            .create_group(
                r.tenant,
                &json!({"displayName": "Engineering", "members": [{"value": lea.to_string()}, {"value": bo.to_string()}]}),
            )
            .await
            .unwrap(),
    );
    assert_eq!(admins["members"][0]["value"], lea.to_string());
    let roles = r.dir.roles_of(r.tenant, lea);
    assert!(roles.contains("admin") && roles.contains("member"));
    assert_eq!(
        r.dir.teams_of(r.tenant, lea),
        ["Engineering".to_owned()].into()
    );
    assert!(!r.dir.roles_of(r.tenant, bo).contains("admin"));

    // The user resource lists their groups.
    let u = body(r.scim.get_user(r.tenant, &lea.to_string()).await.unwrap());
    assert_eq!(u["groups"].as_array().unwrap().len(), 2);

    // PATCH remove by member filter, then add.
    let eng_id = eng["id"].as_str().unwrap();
    r.scim
        .patch_group(
            r.tenant,
            eng_id,
            &patch(json!([{"op": "remove", "path": format!("members[value eq \"{bo}\"]")}])),
        )
        .await
        .unwrap();
    assert!(r.dir.teams_of(r.tenant, bo).is_empty());
    r.scim
        .patch_group(
            r.tenant,
            eng_id,
            &patch(json!([{"op": "add", "path": "members", "value": [{"value": bo.to_string()}]}])),
        )
        .await
        .unwrap();
    assert_eq!(
        r.dir.teams_of(r.tenant, bo),
        ["Engineering".to_owned()].into()
    );

    // Replace the group: bo out, nobody else changed.
    r.scim
        .replace_group(
            r.tenant,
            eng_id,
            &json!({"displayName": "Engineering", "members": [{"value": lea.to_string()}]}),
        )
        .await
        .unwrap();
    assert!(r.dir.teams_of(r.tenant, bo).is_empty());

    // Deleting the admin group takes the role away; member stays.
    r.scim
        .delete_group(r.tenant, admins["id"].as_str().unwrap())
        .await
        .unwrap();
    assert_eq!(r.dir.roles_of(r.tenant, lea), ["member".to_owned()].into());
    assert_eq!(
        r.dir.teams_of(r.tenant, lea),
        ["Engineering".to_owned()].into()
    );

    // Listing and filtering groups.
    let found = body(
        r.scim
            .list_groups(r.tenant, Some("displayName eq \"engineering\""), None, None)
            .await
            .unwrap(),
    );
    assert_eq!(found["totalResults"], 1);
}

#[tokio::test]
async fn group_rules() {
    let r = rig();
    let lea = pid(&body(
        r.scim
            .create_user(r.tenant, &user("lea@corp.example"))
            .await
            .unwrap(),
    ));
    r.scim
        .create_group(r.tenant, &json!({"displayName": "Sales"}))
        .await
        .unwrap();
    let dup = r
        .scim
        .create_group(r.tenant, &json!({"displayName": "sales"}))
        .await
        .unwrap_err();
    assert_eq!(dup.status, 409);
    assert_eq!(
        r.scim
            .create_group(r.tenant, &json!({}))
            .await
            .unwrap_err()
            .status,
        400
    );
    // A member must be a person of this workspace.
    let ghost = PersonId::new().to_string();
    let e = r
        .scim
        .create_group(
            r.tenant,
            &json!({"displayName": "Ops", "members": [{"value": ghost}]}),
        )
        .await
        .unwrap_err();
    assert_eq!((e.status, e.scim_type), (400, Some("invalidValue")));
    let e = r
        .scim
        .create_group(
            r.tenant,
            &json!({"displayName": "Ops", "members": [{"value": "nope"}]}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.status, 400);
    // A deleted person drops out of their groups and loses what they granted.
    let eng = body(
        r.scim
            .create_group(
                r.tenant,
                &json!({"displayName": "Eng", "members": [{"value": lea.to_string()}]}),
            )
            .await
            .unwrap(),
    );
    r.scim
        .delete_user(r.tenant, &lea.to_string())
        .await
        .unwrap();
    let again = body(
        r.scim
            .get_group(r.tenant, eng["id"].as_str().unwrap())
            .await
            .unwrap(),
    );
    assert_eq!(again["members"], json!([]));
    assert!(r.dir.teams_of(r.tenant, lea).is_empty());
}

#[tokio::test]
async fn a_tenants_scim_cannot_see_or_touch_another_tenant() {
    let r = rig();
    let other = r.dir.add_tenant("rival.example", false);
    let lea = pid(&body(
        r.scim
            .create_user(r.tenant, &user("lea@corp.example"))
            .await
            .unwrap(),
    ));
    let spy = pid(&body(
        r.scim
            .create_user(other, &user("spy@rival.example"))
            .await
            .unwrap(),
    ));
    let group = body(
        r.scim
            .create_group(r.tenant, &json!({"displayName": "Admin"}))
            .await
            .unwrap(),
    );
    let gid = group["id"].as_str().unwrap().to_owned();

    // The other tenant cannot read, change, delete or list ours.
    assert_eq!(
        r.scim
            .get_user(other, &lea.to_string())
            .await
            .unwrap_err()
            .status,
        404
    );
    assert_eq!(
        r.scim
            .patch_user(
                other,
                &lea.to_string(),
                &patch(json!([{"op": "replace", "path": "active", "value": false}]))
            )
            .await
            .unwrap_err()
            .status,
        404
    );
    assert_eq!(
        r.scim
            .delete_user(other, &lea.to_string())
            .await
            .unwrap_err()
            .status,
        404
    );
    assert_eq!(r.scim.get_group(other, &gid).await.unwrap_err().status, 404);
    assert_eq!(
        r.scim.delete_group(other, &gid).await.unwrap_err().status,
        404
    );
    let list = body(r.scim.list_users(other, None, None, None).await.unwrap());
    assert_eq!(list["totalResults"], 1);
    assert_eq!(list["Resources"][0]["id"], spy.to_string());
    // And cannot put one of our people in their group.
    let theirs = body(
        r.scim
            .create_group(other, &json!({"displayName": "Admin"}))
            .await
            .unwrap(),
    );
    let e = r
        .scim
        .patch_group(
            other,
            theirs["id"].as_str().unwrap(),
            &patch(
                json!([{"op": "add", "path": "members", "value": [{"value": lea.to_string()}]}]),
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(e.status, 400);
    assert!(!r.dir.roles_of(r.tenant, lea).contains("admin"));
    // Our person is untouched.
    let still = body(r.scim.get_user(r.tenant, &lea.to_string()).await.unwrap());
    assert_eq!(still["active"], true);
}

#[tokio::test]
async fn service_provider_config_says_what_is_supported() {
    let r = rig();
    let c = r.scim.service_provider_config();
    assert_eq!(c["patch"]["supported"], true);
    assert_eq!(c["bulk"]["supported"], false);
    assert_eq!(c["filter"]["supported"], true);
    assert_eq!(c["authenticationSchemes"][0]["type"], "oauthbearertoken");
}
