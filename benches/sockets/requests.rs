//! What is sent, and what the example answers. The answers are the same at any time: none shows
//! what a mutation before it has left.

/// One request, as a client sends it again and again.
pub struct Asked {
    pub name: &'static str,
    /// The body, in JSON.
    pub body: &'static str,
    /// Who is asking, if they have to say so.
    pub authorization: Option<&'static str>,
    /// The body of the answer.
    pub answer: &'static str,
}

const ASKED: [Asked; 3] = [
    // Two objects, and nothing to wait for.
    Asked {
        name: "query",
        body: r#"{"query":"{ books(first: 2, order: OLDEST_FIRST) { id title published } }"}"#,
        authorization: None,
        answer: r#"{"data":{"books":[{"id":"book-1","title":"Frankenstein","published":"1818-01-01"},{"id":"book-2","title":"The Last Man","published":"1826-01-23"}]}}"#,
    },
    // Three loaders, one of them asked for what another found.
    Asked {
        name: "loads",
        body: r#"{"query":"{ books(order: OLDEST_FIRST) { title author { name } reviews(first: 1) { rating reader { name } } } }"}"#,
        authorization: None,
        answer: r#"{"data":{"books":[{"title":"Frankenstein","author":{"name":"Mary Shelley"},"reviews":[{"rating":5,"reader":{"name":"Bob"}}]},{"title":"The Last Man","author":{"name":"Mary Shelley"},"reviews":[]},{"title":"Notes on the Analytical Engine","author":{"name":"Ada Lovelace"},"reviews":[]},{"title":"From the Earth to the Moon","author":{"name":"Jules Verne"},"reviews":[{"rating":3,"reader":{"name":"Bob"}}]}]}}"#,
    },
    // Variables, a lock that is held to write, and two loads. The review is of a book that has
    // others before it, which is why `loads` does not show it.
    Asked {
        name: "mutation",
        body: r#"{"query":"mutation ($review: NewReview!) { addReview(review: $review) { rating text book { title } reader { name } } }","variables":{"review":{"book":"book-1","rating":4,"text":"Again."}}}"#,
        authorization: Some("Bearer reader-2"),
        answer: r#"{"data":{"addReview":{"rating":4,"text":"Again.","book":{"title":"Frankenstein"},"reader":{"name":"Bob"}}}}"#,
    },
];

impl Asked {
    pub fn named(name: &str) -> Result<&'static Asked, String> {
        ASKED.iter().find(|asked| asked.name == name).ok_or_else(|| {
            let names: Vec<_> = ASKED.iter().map(|asked| asked.name).collect();
            format!("there is no request `{name}`, only {names:?}")
        })
    }
}
