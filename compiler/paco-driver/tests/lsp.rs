//! `paco lsp` as an editor uses it: a process that answers JSON-RPC.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

struct Client {
    server: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    last_id: u64,
    /// The `publishDiagnostics` that came while waiting for an answer.
    published: Vec<Value>,
}

impl Client {
    fn start(dir: &Path) -> Self {
        Self::start_with(dir, &json!({}))
    }

    fn start_with(dir: &Path, capabilities: &Value) -> Self {
        let mut server = Command::new(env!("CARGO_BIN_EXE_paco"))
            .arg("lsp")
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("paco should start");
        let input = server.stdin.take();
        let output = BufReader::new(server.stdout.take().expect("the server should answer"));
        let mut client = Self { server, input, output, last_id: 0, published: Vec::new() };
        client.ask("initialize", json!({"capabilities": capabilities}));
        client.notify("initialized", json!({}));
        client
    }

    fn send(&mut self, message: &Value) {
        let body = message.to_string();
        let input = self.input.as_mut().expect("the server should answer");
        write!(input, "Content-Length: {}\r\n\r\n{body}", body.len()).expect("the server should answer");
        input.flush().expect("the server should answer");
    }

    fn receive(&mut self) -> Value {
        let mut length = 0;
        loop {
            let mut line = String::new();
            assert!(
                self.output.read_line(&mut line).expect("the server should answer") > 0,
                "the server closed its output"
            );
            if line == "\r\n" {
                break;
            }
            length = line
                .strip_prefix("Content-Length: ")
                .expect("the server should answer")
                .trim()
                .parse()
                .expect("the server should answer");
        }
        let mut body = vec![0; length];
        self.output.read_exact(&mut body).expect("the server should answer");
        serde_json::from_slice(&body).expect("the server should answer")
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    /// The whole response, a result or an error.
    fn request(&mut self, method: &str, params: Value) -> Value {
        self.last_id += 1;
        let id = self.last_id;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let message = self.receive();
            if message["id"] == id {
                return message;
            }
            self.published.push(message);
        }
    }

    fn ask(&mut self, method: &str, params: Value) -> Value {
        let response = self.request(method, params);
        assert!(response.get("error").is_none(), "{method}: {response}");
        response["result"].clone()
    }

    fn open(&mut self, file: &Path, text: &str) {
        self.notify(
            "textDocument/didOpen",
            json!({"textDocument": {"uri": uri(file), "languageId": "paco", "version": 1, "text": text}}),
        );
    }

    fn change(&mut self, file: &Path, text: &str) {
        self.notify(
            "textDocument/didChange",
            json!({"textDocument": {"uri": uri(file), "version": 2}, "contentChanges": [{"text": text}]}),
        );
    }

    /// The next diagnostics of `file`, waiting for them.
    fn diagnostics(&mut self, file: &Path) -> Vec<Value> {
        let uri = uri(file);
        loop {
            let message = if self.published.is_empty() { self.receive() } else { self.published.remove(0) };
            if message["method"] == "textDocument/publishDiagnostics" && message["params"]["uri"] == uri {
                return message["params"]["diagnostics"].as_array().expect("the server should answer").clone();
            }
        }
    }

    fn at(&mut self, method: &str, file: &Path, position: (u32, u32)) -> Value {
        self.ask(method, place(file, position))
    }

    fn finish(mut self) {
        assert_eq!(self.ask("shutdown", Value::Null), Value::Null);
        self.notify("exit", Value::Null);
        assert!(self.server.wait().expect("the server should answer").success());
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // Closing its input ends the server, also when the test failed.
        self.input = None;
        let _ = self.server.wait();
    }
}

/// The address the server gives a file: on Windows, a temporary directory also
/// has a short name, and a `:` is written `%3A`.
fn uri(file: &Path) -> String {
    let path = file.canonicalize().unwrap_or_else(|_| file.to_path_buf());
    let path = path.to_string_lossy().replace('\\', "/");
    let path = path.strip_prefix("//?/").unwrap_or(&path).replace(':', "%3A");
    if path.starts_with('/') { format!("file://{path}") } else { format!("file:///{path}") }
}

fn place(file: &Path, (line, character): (u32, u32)) -> Value {
    json!({"textDocument": {"uri": uri(file)}, "position": {"line": line, "character": character}})
}

fn range(line: u32, from: u32, to: u32) -> Value {
    json!({"start": {"line": line, "character": from}, "end": {"line": line, "character": to}})
}

/// A copy of `tests/query/geo`, to change.
struct Geo {
    root: tempfile::TempDir,
}

impl Geo {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("the project should be writable");
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/query/geo");
        fs::create_dir(root.path().join("shape")).expect("the project should be writable");
        for file in ["paco.mod", "main.paco", "shape/shape.paco"] {
            fs::copy(from.join(file), root.path().join(file)).expect("the project should be writable");
        }
        Self { root }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        fs::write(self.file(name), text).expect("the project should be writable");
        self.file(name)
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.file(name)).expect("the project should be writable")
    }
}

#[test]
fn a_name_leads_to_its_definition_its_uses_and_its_documentation() {
    let geo = Geo::new();
    let (main, shape) = (geo.file("main.paco"), geo.file("shape/shape.paco"));
    let mut client = Client::start(geo.root.path());

    // `area` in `shape::area(2, 3)`.
    let definition = client.at("textDocument/definition", &main, (5, 20));
    assert_eq!(definition, json!([{"uri": uri(&shape), "range": range(3, 7, 11)}]));

    let hover = client.at("textDocument/hover", &main, (5, 20));
    assert_eq!(hover["range"], range(5, 19, 23));
    let shown = hover["contents"]["value"].as_str().unwrap();
    assert_eq!(shown, "```paco\npub fn area(w: i64, h: i64) -> i64\n```\n\n---\n\nArea of a rectangle.");

    let local = client.at("textDocument/hover", &main, (5, 8));
    assert_eq!(local["contents"]["value"], "```paco\nlet a: i64\n```");

    // Asked from the definition, in a file the client never opened.
    let mut params = place(&shape, (3, 9));
    params["context"] = json!({"includeDeclaration": false});
    let references = client.ask("textDocument/references", params.clone());
    assert_eq!(references, json!([{"uri": uri(&main), "range": range(5, 19, 23)}]));
    params["context"] = json!({"includeDeclaration": true});
    assert_eq!(client.ask("textDocument/references", params).as_array().unwrap().len(), 2);
    client.finish();
}

#[test]
fn an_error_in_unsaved_text_appears_and_goes_away() {
    let geo = Geo::new();
    let main = geo.file("main.paco");
    let saved = geo.read("main.paco");
    let mut client = Client::start(geo.root.path());
    client.open(&main, &saved);
    assert_eq!(client.diagnostics(&main), Vec::<Value>::new());

    client.change(&main, &saved.replace("print(a)", "print(b)"));
    let shown = client.diagnostics(&main);
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(shown[0]["range"], range(6, 10, 11));
    assert_eq!(shown[0]["severity"], 1);
    assert_eq!(shown[0]["code"], "PACO-E0201");

    client.change(&main, &saved);
    assert_eq!(client.diagnostics(&main), Vec::<Value>::new());
    assert_eq!(geo.read("main.paco"), saved);
    client.finish();
}

#[test]
fn an_open_document_wins_over_its_file_for_the_modules_that_import_it() {
    let geo = Geo::new();
    let (main, shape) = (geo.file("main.paco"), geo.file("shape/shape.paco"));
    let mut client = Client::start(geo.root.path());
    client.open(&main, &geo.read("main.paco"));
    assert_eq!(client.diagnostics(&main), Vec::<Value>::new());
    client.open(&shape, "module shape;\n\npub fn area(w: i64) -> i64 { w }\n");
    assert_eq!(client.diagnostics(&main).len(), 1);

    // Closing it without saving goes back to the text on disk.
    client.notify("textDocument/didClose", json!({"textDocument": {"uri": uri(&shape)}}));
    assert_eq!(client.diagnostics(&main), Vec::<Value>::new());
    client.finish();
}

#[test]
fn the_rest_of_a_program_with_a_syntax_error_still_answers() {
    let geo = Geo::new();
    let main = geo.file("main.paco");
    let text = "module geo;\n\nuse geo/shape;\n\nfn main() {\n    let a = shape::area(2, 3);\n    let b = a.;\n    print(a);\n}\n";
    let mut client = Client::start(geo.root.path());
    client.open(&main, text);
    assert!(!client.diagnostics(&main).is_empty());
    let hover = client.at("textDocument/hover", &main, (5, 8));
    assert_eq!(hover["contents"]["value"], "```paco\nlet a: i64\n```");
    let definition = client.at("textDocument/definition", &main, (5, 20));
    assert_eq!(definition[0]["uri"], uri(&geo.file("shape/shape.paco")));
    // It can't be formatted, which isn't an error.
    let formatted = client.ask("textDocument/formatting", json!({"textDocument": {"uri": uri(&main)}}));
    assert_eq!(formatted, Value::Null);
    client.finish();
}

#[test]
fn a_column_after_an_emoji_counts_the_units_the_client_asked_for() {
    let geo = Geo::new();
    let main = geo.file("main.paco");
    let text = "module geo;\n\nfn main() {\n    let n = 1; print(\"😀\"); print(n);\n}\n";
    for (encoding, column) in [("utf-16", 34), ("utf-8", 36)] {
        let capabilities = json!({"general": {"positionEncodings": [encoding]}});
        let mut client = Client::start_with(geo.root.path(), &capabilities);
        client.open(&main, text);
        let definition = client.at("textDocument/definition", &main, (3, column));
        assert_eq!(definition, json!([{"uri": uri(&main), "range": range(3, 8, 9)}]), "{encoding}");
        let hover = client.at("textDocument/hover", &main, (3, column));
        assert_eq!(hover["range"], range(3, column, column + 1), "{encoding}");
        client.finish();
    }
}

#[test]
fn a_type_of_another_module_is_not_mistaken_for_the_module() {
    let geo = Geo::new();
    let shape = geo.write(
        "shape/shape.paco",
        "module shape;\n\npub struct Rect { pub w: i64 }\n\npub fn area(w: i64, h: i64) -> Rect { Rect { w: w * h } }\n",
    );
    let main = geo.write(
        "main.paco",
        "module geo;\n\nuse geo/shape;\n\nfn wide(r: shape::Rect) -> i64 { r.w }\n\nfn main() { print(wide(shape::area(2, 3))); }\n",
    );
    let mut client = Client::start(geo.root.path());
    let module = client.at("textDocument/definition", &main, (4, 13));
    assert_eq!(module, json!([{"uri": uri(&shape), "range": range(0, 7, 12)}]));
    let rect = client.at("textDocument/definition", &main, (4, 20));
    assert_eq!(rect, json!([{"uri": uri(&shape), "range": range(2, 11, 15)}]));
    client.finish();
}

fn rename(client: &mut Client, file: &Path, position: (u32, u32), name: &str) -> Value {
    let mut params = place(file, position);
    params["newName"] = json!(name);
    client.request("textDocument/rename", params)
}

#[test]
fn a_rename_changes_every_use_and_no_file() {
    let geo = Geo::new();
    let (main, shape) = (geo.file("main.paco"), geo.file("shape/shape.paco"));
    let before = (geo.read("main.paco"), geo.read("shape/shape.paco"));
    let mut client = Client::start(geo.root.path());
    let renamed = rename(&mut client, &main, (5, 20), "surface");
    let edit = |range: Value| json!([{"range": range, "newText": "surface"}]);
    assert_eq!(
        renamed["result"],
        json!({"changes": {uri(&main): edit(range(5, 19, 23)), uri(&shape): edit(range(3, 7, 11))}})
    );
    assert_eq!((geo.read("main.paco"), geo.read("shape/shape.paco")), before);
    client.finish();
}

#[test]
fn a_rename_that_would_change_the_program_is_refused() {
    let geo = Geo::new();
    let main = geo.write(
        "main.paco",
        "module geo;\n\nfn twice(n: i64) -> i64 { n * 2 }\n\nfn main() {\n    let a = 1;\n    let b = twice(a);\n    print(b);\n}\n",
    );
    let mut client = Client::start(geo.root.path());
    for (position, name, why) in [
        ((6, 8), "a", "already names"),
        ((5, 8), "twice", "already names"),
        ((2, 3), "main", "already names"),
        ((2, 3), "print", "already names"),
        ((5, 8), "let", "not a valid name"),
        ((7, 4), "show", "of this project"),
    ] {
        let response = rename(&mut client, &main, position, name);
        assert!(response.get("result").is_none(), "{name}: {response}");
        let message = response["error"]["message"].as_str().unwrap();
        assert!(message.contains(why), "{name}: {message}");
    }
    client.finish();
}

#[test]
fn a_rename_keeps_the_other_half_of_a_shorthand_field() {
    let geo = Geo::new();
    let source = "module geo;\n\nstruct Point { x: i64 }\n\nfn main() {\n    let x = 1;\n    let p = Point { x };\n    print(p.x);\n}\n";
    let main = geo.write("main.paco", source);
    let mut client = Client::start(geo.root.path());
    let edits = |response: &Value| -> Vec<(u64, String)> {
        let edits = response["result"]["changes"][uri(&main)].as_array().unwrap_or_else(|| panic!("{response}"));
        let edit = |edit: &Value| {
            (edit["range"]["start"]["line"].as_u64().unwrap(), edit["newText"].as_str().unwrap().to_string())
        };
        edits.iter().map(edit).collect()
    };
    let field = rename(&mut client, &main, (2, 15), "left");
    assert_eq!(edits(&field), [(2, "left".into()), (6, "left: x".into()), (7, "left".into())]);
    let variable = rename(&mut client, &main, (5, 8), "start");
    assert_eq!(edits(&variable), [(5, "start".into()), (6, "x: start".into())]);
    client.finish();
}

#[test]
fn a_document_is_formatted_and_outlined_from_its_open_text() {
    let geo = Geo::new();
    let main = geo.file("main.paco");
    let mut client = Client::start(geo.root.path());
    client.open(&main, "module geo;\n\nstruct  P{x:i64}\n\nmethods P { fn get(&self)->i64{self.x} }\n\nfn main(){print(P{x:1}.get());}\n");
    let document = json!({"textDocument": {"uri": uri(&main)}});
    let edits = client.ask("textDocument/formatting", document.clone());
    assert_eq!(edits[0]["range"]["start"], json!({"line": 0, "character": 0}));
    let formatted = edits[0]["newText"].as_str().unwrap().to_string();
    assert!(formatted.contains("struct P {"), "{formatted}");
    client.change(&main, &formatted);
    assert_eq!(client.ask("textDocument/formatting", document.clone()), json!([]));

    let symbols = client.ask("textDocument/documentSymbol", document);
    let names: Vec<_> = symbols.as_array().unwrap().iter().map(|symbol| symbol["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["P", "get", "main"]);
    assert_eq!(symbols[0]["children"][0]["name"], "x");
    client.finish();
}

#[test]
fn a_diagnostic_with_a_fix_offers_it() {
    let geo = Geo::new();
    let main = geo.file("main.paco");
    let mut client = Client::start(geo.root.path());
    client.open(
        &main,
        "module geo;\n\nfn half(n: i64) -> Result<i64, string> { Ok(n / 2) }\n\nfn main() {\n    half(4);\n}\n",
    );
    let actions = client.ask(
        "textDocument/codeAction",
        json!({"textDocument": {"uri": uri(&main)}, "range": range(5, 6, 6), "context": {"diagnostics": []}}),
    );
    let edit = &actions[0]["edit"]["changes"][uri(&main)][0];
    assert_eq!(edit, &json!({"range": range(5, 4, 4), "newText": "let _ = "}), "{actions}");
    client.finish();
}

#[test]
fn a_request_that_makes_no_sense_is_an_error_and_the_server_goes_on() {
    let geo = Geo::new();
    let mut client = Client::start(geo.root.path());
    let unknown = client.request("paco/unknown", Value::Null);
    assert_eq!(unknown["error"]["code"], -32601);
    let missing = client.request("textDocument/hover", place(&geo.file("missing.paco"), (0, 0)));
    assert_eq!(missing["error"]["code"], -32602);
    assert_ne!(client.at("textDocument/hover", &geo.file("main.paco"), (5, 20)), Value::Null);
    client.finish();
}
