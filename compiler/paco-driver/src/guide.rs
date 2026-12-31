//! `paco guide`: how to write Paco, as text built into the compiler, so it
//! describes the version that prints it and needs no network and no project.

use serde_json::json;

/// The `AGENTS.md` that `paco new` writes. It holds no language rules: they
/// would go stale when the project moves to another compiler.
pub const PROJECT_AGENTS: &str = include_str!("project_agents.md");

struct Topic {
    name: &'static str,
    summary: &'static str,
    text: &'static str,
}

const OVERVIEW: &str = include_str!("../../../docs/guide/overview.md");

macro_rules! topics {
    ($($name:literal: $summary:literal,)*) => {
        &[$(Topic {
            name: $name,
            summary: $summary,
            text: include_str!(concat!("../../../docs/guide/", $name, ".md")),
        },)*]
    };
}

const TOPICS: &[Topic] = topics! {
    "syntax": "items, types, numbers, structs, enums, patterns and text",
    "ownership": "moves, borrows, loops over a collection, `Box`, `Rc` and cells",
    "errors": "`Option`, `Result`, `?`, converting errors, and panics",
    "traits": "traits, generics, `dyn`, operators and iterators",
    "closures": "`fn` and `move fn`, and which one to take, store or return",
    "concurrency": "`spawn`, `join`, channels, `select`, `Arc` and `Mutex`",
    "modules": "files, imports, `pub`, `paco.mod` and dependencies",
    "testing": "`_test.paco` files, assertions and benchmarks",
    "stdlib": "collections, strings, files, processes, time and sockets",
    "comptime": "values computed while compiling, and your own `#[derive(..)]`",
    "tensors": "dimensions checked by the compiler, and gradients",
    "ffi": "calling C, `unsafe` and raw pointers",
};

/// The text of `topic`, or the overview with the list of topics.
pub fn guide(topic: Option<&str>) -> Result<String, String> {
    let Some(name) = topic else {
        let mut text = OVERVIEW.to_string();
        for topic in TOPICS {
            text.push_str(&format!("{:<13}{}\n", topic.name, topic.summary));
        }
        text.push_str("```\n");
        if crate::json::active() {
            let topics: Vec<_> =
                TOPICS.iter().map(|topic| json!({"name": topic.name, "summary": topic.summary})).collect();
            crate::json::push(&json!({"type": "guide", "topic": "overview", "text": text, "topics": topics}));
        }
        return Ok(text);
    };
    let Some(topic) = TOPICS.iter().find(|topic| topic.name == name) else {
        let names: Vec<_> = TOPICS.iter().map(|topic| topic.name).collect();
        return Err(format!("the guide has no topic `{name}`; the topics are {}", names.join(", ")));
    };
    if crate::json::active() {
        crate::json::push(&json!({"type": "guide", "topic": topic.name, "text": topic.text}));
    }
    Ok(topic.text.to_string())
}
