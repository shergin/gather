//! The example without a connection: its schema, and how often it asks the store.

use std::sync::Arc;

use manifold::server::Handler;
use manifold::{Context, Request};
use manifold_subgraph::handler;
use manifold_subgraph::schema::subgraph;
use manifold_subgraph::store::Store;

fn sample() -> (Arc<Store>, Handler<Context>) {
    let store = Arc::new(Store::sample());
    (store.clone(), handler(store).unwrap())
}

/// Asks for entities as the router does, with the selection `of` and the JSON `representations`.
async fn entities(subgraph: &Handler<Context>, of: &str, representations: &[&str]) -> String {
    let document = format!("query ($representations: [_Any!]!) {{ _entities(representations: $representations) {{ {of} }} }}");
    let variables = format!(r#"{{ "representations": [{}] }}"#, representations.join(", "));
    let reply = subgraph.endpoint().service().execute(&document, None, Some(&variables), Request::new(subgraph.gate())).await;
    String::from_utf8(reply.to_json()).unwrap()
}

/// Two hundred reviews, of which the store has three.
#[tokio::test]
async fn many_entities_are_one_call_of_a_loader() {
    let (store, subgraph) = sample();
    let reviews: Vec<String> = (1..=200).map(|n| format!(r#"{{ "__typename": "Review", "id": "review-{n}" }}"#)).collect();
    let answer = entities(&subgraph, "... on Review { stars }", &reviews.iter().map(String::as_str).collect::<Vec<_>>()).await;
    assert_eq!(answer, format!(r#"{{"data":{{"_entities":[{{"stars":5}},{{"stars":4}},{{"stars":2}}{}]}}}}"#, ",null".repeat(197)));
    assert_eq!(store.queries(), 1);
}

/// Nothing is looked up for a product itself, and two fields share the call for the reviews.
#[tokio::test]
async fn the_fields_of_many_products_share_a_call() {
    let (store, subgraph) = sample();
    let products = [r#"{ "__typename": "Product", "id": "kettle" }"#, r#"{ "__typename": "Product", "id": "teapot" }"#];
    let answer = entities(&subgraph, "... on Product { rating reviews { stars } }", &products).await;
    assert_eq!(answer, r#"{"data":{"_entities":[{"rating":3.5,"reviews":[{"stars":2},{"stars":5}]},{"rating":4,"reviews":[{"stars":4}]}]}}"#);
    assert_eq!(store.queries(), 1);
}

/// What a field requires comes with the product. A router always brings it, and without it that
/// field is an error.
#[tokio::test]
async fn a_required_value_is_the_routers() {
    let (store, subgraph) = sample();
    let products = [
        r#"{ "__typename": "Product", "id": "kettle", "discontinued": false }"#,
        r#"{ "__typename": "Product", "id": "toaster", "discontinued": true }"#,
        r#"{ "__typename": "Product", "id": "teapot" }"#,
    ];
    let answer = entities(&subgraph, "... on Product { acceptsReviews }", &products).await;
    let error = r#"{"message":"the router did not say whether it is discontinued","locations":[{"line":1,"column":102}],"path":["_entities",2,"acceptsReviews"]}"#;
    assert_eq!(answer, format!(r#"{{"errors":[{error}],"data":{{"_entities":[{{"acceptsReviews":true}},{{"acceptsReviews":false}},null]}}}}"#));
    assert_eq!(store.queries(), 0);
}

/// A type with two keys has a loader for each.
#[tokio::test]
async fn a_review_is_found_by_either_key() {
    let (store, subgraph) = sample();
    let reviews = [
        r#"{ "__typename": "Review", "product": { "id": "kettle" }, "author": { "id": "bob" } }"#,
        r#"{ "__typename": "Review", "id": "review-1" }"#,
        r#"{ "__typename": "Review", "product": { "id": "teapot" }, "author": { "id": "bob" } }"#,
    ];
    let answer = entities(&subgraph, "... on Review { text author { id } }", &reviews).await;
    assert_eq!(answer, r#"{"data":{"_entities":[{"text":"It rusts.","author":{"id":"bob"}},{"text":"It boils.","author":{"id":"ada"}},null]}}"#);
    assert_eq!(store.queries(), 2);
}

/// The contract is what the graph is composed from, to the letter, so that a change of it is seen in
/// a review. Whether the change breaks the graph is for composition to say, which knows the others.
#[test]
fn the_contract_is_what_the_types_say() {
    let contract = include_str!("schema.graphql").trim_end();
    let anew = "cargo run -p manifold-subgraph -- sdl > examples/subgraph/tests/schema.graphql";
    assert!(subgraph().unwrap().sdl() == contract, "`schema.graphql` is not what the types say, and is to be written anew:\n{anew}");
}
