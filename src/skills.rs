//! Agent Skills served over MCP (the `io.modelcontextprotocol/skills`
//! extension, SEP-2640): the skills under `skills/` are built into the binary,
//! listed by `skills/list`, described by `skills/get`, and their files read
//! with `resources/read` at `skill://<name>/<path>`.

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

pub const EXTENSION: &str = "io.modelcontextprotocol/skills";

/// How long a client may cache a skills answer, and for whom.
const TTL_MS: u64 = 300_000;
const CACHE_SCOPE: &str = "public";

/// Every served file: (skill name, path inside the skill, contents).
const FILES: &[(&str, &str, &str)] = &[
    (
        "tool-discovery",
        "SKILL.md",
        include_str!("../skills/tool-discovery/SKILL.md"),
    ),
    (
        "tool-discovery",
        "agents/openai.yaml",
        include_str!("../skills/tool-discovery/agents/openai.yaml"),
    ),
];

fn uri(skill: &str, path: &str) -> String {
    format!("skill://{skill}/{path}")
}

fn mime_type(path: &str) -> &'static str {
    if path.ends_with(".md") {
        "text/markdown"
    } else if path.ends_with(".yaml") || path.ends_with(".yml") {
        "application/yaml"
    } else {
        "text/plain"
    }
}

/// The YAML frontmatter of a SKILL.md as a JSON object.
fn frontmatter(text: &str) -> Map<String, Value> {
    let body = text
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---"))
        .map(|(yaml, _)| yaml)
        .unwrap_or("");
    serde_yaml::from_str::<Value>(body)
        .ok()
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default()
}

fn skill_names() -> Vec<&'static str> {
    let mut names: Vec<_> = FILES.iter().map(|(skill, _, _)| *skill).collect();
    names.dedup();
    names
}

fn skill(name: &str) -> Option<Value> {
    let files: Vec<_> = FILES
        .iter()
        .filter(|(skill, _, _)| *skill == name)
        .collect();
    let (_, _, skill_md) = files.iter().find(|(_, path, _)| *path == "SKILL.md")?;
    let resources: Vec<_> = files
        .iter()
        .map(|(skill, path, text)| {
            json!({
                "uri": uri(skill, path),
                "digest": format!("sha256:{:x}", Sha256::digest(text.as_bytes())),
                "size": text.len(),
            })
        })
        .collect();
    Some(json!({
        "uri": uri(name, "SKILL.md"),
        "frontmatter": frontmatter(skill_md),
        "resources": resources,
    }))
}

fn complete(mut result: Value) -> Value {
    result["resultType"] = json!("complete");
    result["ttlMs"] = json!(TTL_MS);
    result["cacheScope"] = json!(CACHE_SCOPE);
    result
}

/// `skills/list`: every served skill, on one page.
pub fn list() -> Value {
    let skills: Vec<_> = skill_names().into_iter().filter_map(skill).collect();
    complete(json!({ "skills": skills }))
}

/// `skills/get` for a skill's SKILL.md URI, or an error message.
pub fn get(params: &Value) -> Result<Value, String> {
    let requested = params.get("uri").and_then(Value::as_str).unwrap_or("");
    skill_names()
        .into_iter()
        .find(|name| uri(name, "SKILL.md") == requested)
        .and_then(skill)
        .map(|skill| complete(json!({ "skill": skill })))
        .ok_or_else(|| format!("No skill is served at {requested}"))
}

/// `resources/list`: the skills' files, SKILL.md carrying the skill's name
/// and description.
pub fn resources() -> Value {
    let resources: Vec<_> = FILES
        .iter()
        .map(|(skill, path, text)| {
            let mut resource = json!({
                "uri": uri(skill, path),
                "name": format!("{skill}/{path}"),
                "mimeType": mime_type(path),
                "size": text.len(),
            });
            if *path == "SKILL.md" {
                let meta = frontmatter(text);
                resource["name"] = meta.get("name").cloned().unwrap_or(json!(skill));
                if let Some(description) = meta.get("description") {
                    resource["description"] = description.clone();
                }
            }
            resource
        })
        .collect();
    complete(json!({ "resources": resources }))
}

/// `resources/read` for a served file, or an error message.
pub fn read(params: &Value) -> Result<Value, String> {
    let requested = params.get("uri").and_then(Value::as_str).unwrap_or("");
    FILES
        .iter()
        .find(|(skill, path, _)| uri(skill, path) == requested)
        .map(|(_, path, text)| {
            complete(json!({
                "contents": [{ "uri": requested, "mimeType": mime_type(path), "text": text }]
            }))
        })
        .ok_or_else(|| format!("No resource is served at {requested}"))
}
