//! MCP stdio server. JSON-RPC 2.0, one message per line.
//! User audio is analyzed locally. Catalog calls are HTTP only.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;

use refbench_dsp::{
    analyze_file_with_mask, analyze_file_with_options, analyze_stem_integrity, decode_buffer,
    kept_frame_mask_file, AnalyzeOptions,
    Detail,
};
use serde_json::{json, Value};

use crate::api;

const TOOLS: &[&str] = &[
    "analyze_local_bounce",
    "search_reference_tracks",
    "get_reference_track",
    "list_collections",
    "get_corridor",
    "compare_bounce",
    "find_similar_references",
    "request_album_ingest",
];

pub fn serve() -> Result<(), String> {
    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    loop {
        let message = match read_message(&mut reader) {
            Ok(Some(message)) => message,
            Ok(None) => break,
            Err(err) => return Err(err),
        };
        if let Some(response) = dispatch(&message) {
            println!("{response}");
            let _ = io::stdout().flush();
        }
    }
    Ok(())
}

fn read_message(reader: &mut BufReader<impl Read>) -> Result<Option<String>, String> {
    loop {
        let mut first = String::new();
        let read = reader
            .read_line(&mut first)
            .map_err(|err| err.to_string())?;
        if read == 0 {
            return Ok(None);
        }
        if first.trim().is_empty() {
            continue;
        }
        if first.to_ascii_lowercase().starts_with("content-length:") {
            let length: usize = first
                .split(':')
                .nth(1)
                .unwrap_or("0")
                .trim()
                .parse()
                .map_err(|err: std::num::ParseIntError| err.to_string())?;
            loop {
                let mut header = String::new();
                reader
                    .read_line(&mut header)
                    .map_err(|err| err.to_string())?;
                if header.trim().is_empty() {
                    break;
                }
            }
            let mut buffer = vec![0u8; length];
            reader
                .read_exact(&mut buffer)
                .map_err(|err| err.to_string())?;
            return String::from_utf8(buffer)
                .map(Some)
                .map_err(|err| err.to_string());
        }
        return Ok(Some(first));
    }
}

fn dispatch(message: &str) -> Option<String> {
    let request: Value = match serde_json::from_str(message) {
        Ok(value) => value,
        Err(err) => {
            return Some(rpc_error(
                Value::Null,
                -32700,
                &format!("parse error: {err}"),
            ));
        }
    };
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let method = request["method"].as_str().unwrap_or("");
    let has_id = request.get("id").is_some();
    let result = match method {
        "initialize" => Ok(initialize(&request["params"])),
        "notifications/initialized" | "initialized" => return None,
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_defs() })),
        "prompts/list" => Ok(json!({
            "prompts": [{
                "name": "interpret_comparison",
                "description": "Interpret a RefBench comparison using the approved mix/master interpreter instructions."
            }]
        })),
        "prompts/get" => prompts_get(&request["params"]),
        "tools/call" => tools_call(&request["params"]),
        _ if has_id => Err((-32601, format!("method not found: {method}"))),
        _ => return None,
    };
    Some(match result {
        Ok(value) => rpc_result(id, value),
        Err((code, message)) => rpc_error(id, code, &message),
    })
}

fn initialize(params: &Value) -> Value {
    let requested = params["protocolVersion"].as_str().unwrap_or("2024-11-05");
    json!({
        "protocolVersion": requested,
        "capabilities": {
            "tools": { "listChanged": false },
            "prompts": { "listChanged": false }
        },
        "serverInfo": { "name": "refbench", "version": env!("CARGO_PKG_VERSION") },
        "instructions": INTERPRETER_INSTRUCTIONS
    })
}

const INTERPRETER_INSTRUCTIONS: &str = include_str!("interpreter_instructions.md");
const COMPARE_BOUNCE_GUARDRAIL: &str = "Commercial references are finished masters; use mode=\"mix\" for unmastered mixes/pre-masters (or if integrated_lufs < -11.5, true_peak_dbtp < -0.8, or filename says mix/pre-master) and treat headroom_summary as remaining mastering margin, not errors. Read clusters[] first (3–5 Mid/Side moves) instead of raw 1/3-octaves; treat p25–p75 as the core pocket and don't chase p50. Ignore benign one-sided info flags (tight mono <120 Hz phase, clean sub HPF roll-off, cleaner true peak) and separate Measurements from Interpretation.";

fn prompts_get(params: &Value) -> Result<Value, (i32, String)> {
    let name = params["name"].as_str().unwrap_or("");
    if name != "interpret_comparison" {
        return Err((-32602, format!("unknown prompt {name}")));
    }
    let comparison = params["arguments"]["comparison_json"]
        .as_str()
        .unwrap_or("")
        .trim();
    let mut text = INTERPRETER_INSTRUCTIONS.trim().to_string();
    if !comparison.is_empty() {
        text.push_str("\n\n## Comparison payload\n");
        text.push_str(comparison);
    }
    Ok(json!({
        "description": "Interpret a RefBench comparison using the approved mix/master interpreter instructions.",
        "messages": [{ "role": "user", "content": { "type": "text", "text": text } }]
    }))
}

fn tools_call(params: &Value) -> Result<Value, (i32, String)> {
    let name = params["name"].as_str().unwrap_or("");
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if !TOOLS.contains(&name) {
        return Err((-32602, format!("unknown tool {name}")));
    }
    match call_tool(name, &arguments) {
        Ok(value) => Ok(tool_result(value, false)),
        Err(message) => Ok(tool_result(json!({ "error": message }), true)),
    }
}

fn tool_result(value: Value, is_error: bool) -> Value {
    let text = serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_string());
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": value,
        "isError": is_error
    })
}

fn call_tool(name: &str, arguments: &Value) -> Result<Value, String> {
    match name {
        "analyze_local_bounce" => {
            let path = required_str(arguments, "path")?;
            let detail = detail_of(
                arguments
                    .get("detail")
                    .and_then(|value| value.as_str())
                    .unwrap_or("compact"),
            )?;
            let gain = optional_f64(arguments, "gain_override_db")?;
            let aac_check = arguments
                .get("aac_check")
                .and_then(|value| value.as_bool())
                .unwrap_or_else(|| crate::config::load().aac_check);
            let document = analyze_file_with_options(
                Path::new(&path),
                detail,
                gain,
                None,
                AnalyzeOptions { aac_check },
            )
            .map_err(|err| err.to_string())?;
            Ok(document)
        }
        "search_reference_tracks" => {
            let config = api::load();
            let query = [
                ("q", string_arg(arguments, "q")),
                ("isrc", string_arg(arguments, "isrc")),
                ("genre", string_arg(arguments, "genre")),
                ("era", string_arg(arguments, "era")),
                ("collection", string_arg(arguments, "collection")),
                ("loudness_tier", string_arg(arguments, "loudness_tier")),
                ("limit", number_arg(arguments, "limit")),
                ("offset", number_arg(arguments, "offset")),
            ];
            api::request(&config, "GET", "/v1/tracks", &query, None)
        }
        "get_reference_track" => {
            let config = api::load();
            let id = required_str(arguments, "id_or_isrc")?;
            let detail = string_arg(arguments, "detail");
            let detail = if detail.is_empty() {
                "compact".to_string()
            } else {
                detail
            };
            api::request(
                &config,
                "GET",
                &format!("/v1/tracks/{}", url_path(&id)),
                &[("detail", detail)],
                None,
            )
        }
        "list_collections" => {
            let config = api::load();
            api::request(
                &config,
                "GET",
                "/v1/collections",
                &[
                    ("genre", string_arg(arguments, "genre")),
                    ("era", string_arg(arguments, "era")),
                    ("loudness_tier", string_arg(arguments, "loudness_tier")),
                ],
                None,
            )
        }
        "get_corridor" => {
            let config = api::load();
            let slug = string_arg(arguments, "collection_slug");
            let track_ids = arguments.get("track_ids").cloned().unwrap_or(json!([]));
            let isrcs = arguments.get("isrcs").cloned().unwrap_or(json!([]));
            let local_vectors = arguments.get("local_vectors").cloned().unwrap_or(json!([]));
            let custom =
                array_len(&track_ids) > 0 || array_len(&isrcs) > 0 || array_len(&local_vectors) > 0;
            if custom {
                api::request(
                    &config,
                    "POST",
                    "/v1/corridors/custom",
                    &[],
                    Some(&json!({
                        "track_ids": track_ids,
                        "isrcs": isrcs,
                        "local_vectors": local_vectors
                    })),
                )
            } else if slug.is_empty() {
                Err("collection_slug or a custom member list is required".into())
            } else {
                api::request(
                    &config,
                    "GET",
                    &format!("/v1/collections/{}/corridor", url_path(&slug)),
                    &[],
                    None,
                )
            }
        }
        "compare_bounce" => compare_bounce(arguments),
        "find_similar_references" => {
            let config = api::load();
            let mut body = json!({
                "vector": arguments.get("vector").cloned().unwrap_or(json!({})),
                "limit": arguments.get("limit").and_then(|value| value.as_u64()).unwrap_or(5)
            });
            for key in ["genre", "era", "loudness_tier", "mode"] {
                let value = string_arg(arguments, key);
                if !value.is_empty() {
                    body[key] = json!(value);
                }
            }
            api::request(&config, "POST", "/v1/similar", &[], Some(&body))
        }
        "request_album_ingest" => {
            let config = api::load();
            let request_id = string_arg(arguments, "request_id");
            if !request_id.is_empty() {
                return api::request(
                    &config,
                    "GET",
                    &format!("/v1/catalog/requests/{}", url_path(&request_id)),
                    &[],
                    None,
                );
            }
            api::request(
                &config,
                "POST",
                "/v1/catalog/requests",
                &[],
                Some(&json!({
                    "artist": string_arg(arguments, "artist"),
                    "album": string_arg(arguments, "album"),
                    "payment_ref": string_arg(arguments, "payment_ref"),
                    "upc": empty_to_null(string_arg(arguments, "upc")),
                    "musicbrainz_release_id": empty_to_null(string_arg(arguments, "musicbrainz_release_id"))
                })),
            )
        }
        other => Err(format!("unknown tool {other}")),
    }
}

fn compare_bounce(arguments: &Value) -> Result<Value, String> {
    let config = api::load();
    let bounce_path = required_str(arguments, "bounce_path")?;
    let detail = detail_of(
        arguments
            .get("detail")
            .and_then(|value| value.as_str())
            .unwrap_or("compact"),
    )?;
    let aac_check = arguments
        .get("aac_check")
        .and_then(|value| value.as_bool())
        .unwrap_or_else(|| crate::config::load().aac_check);
    let bounce = analyze_file_with_options(
        Path::new(&bounce_path),
        detail,
        None,
        None,
        AnalyzeOptions { aac_check },
    )
    .map_err(|err| err.to_string())?;
    let target = arguments
        .get("target")
        .cloned()
        .ok_or_else(|| "target is required".to_string())?;
    let mut body = json!({ "bounce_vector": bounce, "target": target });
    if let Some(mode) = arguments.get("mode").and_then(|value| value.as_str()) {
        body["mode"] = json!(mode);
    }
    if let Some(name) = Path::new(&bounce_path)
        .file_name()
        .and_then(|value| value.to_str())
    {
        body["source_filename"] = json!(name);
    }
    let stems = arguments
        .get("stem_paths")
        .and_then(|value| value.as_array());
    if let Some(stems) = stems {
        if !stems.is_empty() {
            let gain = optional_f64(arguments, "gain_override_db")?
                .or_else(|| body["bounce_vector"]["normalization"]["applied_gain_db"].as_f64());
            let gain = gain.ok_or_else(|| {
                "bounce has no applied_gain_db, so stems cannot share its scale".to_string()
            })?;
            let mut payload = Vec::new();
            let mut decoded = Vec::new();
            let mix = decode_buffer(Path::new(&bounce_path)).map_err(|err| err.to_string())?;
            let mask = kept_frame_mask_file(Path::new(&bounce_path), Some(gain))
                .map_err(|err| err.to_string())?;
            for stem in stems {
                let name = stem["name"].as_str().unwrap_or("").to_string();
                let role = stem["role"].as_str().unwrap_or("").to_string();
                let path = stem["path"].as_str().unwrap_or("");
                if name.is_empty() || role.is_empty() || path.is_empty() {
                    return Err("each stem needs name, role, and path".into());
                }
                let vector = analyze_file_with_mask(
                    Path::new(path),
                    Detail::Compact,
                    Some(gain),
                    Some(&mask),
                )
                .map_err(|err| err.to_string())?;
                let buffer = decode_buffer(Path::new(path)).map_err(|err| err.to_string())?;
                decoded.push((name.clone(), buffer));
                payload.push(json!({ "name": name, "role": role, "vector": vector }));
            }
            body["bus_stems"] = json!(payload);
            body["stem_integrity"] = analyze_stem_integrity(&mix, &decoded).to_json();
        }
    }
    api::request(&config, "POST", "/v1/compare", &[], Some(&body))
}

fn tool_defs() -> Vec<Value> {
    vec![
        tool(
            "analyze_local_bounce",
            "Measure a local WAV, FLAC, AIFF, or MP3 bounce. PCM never leaves this machine.",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "detail": { "type": "string", "enum": ["core", "compact", "fine"] },
                    "gain_override_db": { "type": "number" },
                    "aac_check": { "type": "boolean" }
                },
                "required": ["path"]
            }),
        ),
        tool(
            "search_reference_tracks",
            "Search the reference catalog. At least one filter is required.",
            json!({
                "type": "object",
                "properties": {
                    "q": { "type": "string" },
                    "isrc": { "type": "string" },
                    "genre": { "type": "string" },
                    "era": { "type": "string" },
                    "collection": { "type": "string" },
                    "loudness_tier": { "type": "string" },
                    "limit": { "type": "integer" },
                    "offset": { "type": "integer" }
                }
            }),
        ),
        tool(
            "get_reference_track",
            "Fetch one catalog track by id or ISRC. This is a metered track-vector read.",
            json!({
                "type": "object",
                "properties": {
                    "id_or_isrc": { "type": "string" },
                    "detail": { "type": "string", "enum": ["compact", "fine"] }
                },
                "required": ["id_or_isrc"]
            }),
        ),
        tool(
            "list_collections",
            "List curated example collections.",
            json!({
                "type": "object",
                "properties": {
                    "genre": { "type": "string" },
                    "era": { "type": "string" },
                    "loudness_tier": { "type": "string" }
                }
            }),
        ),
        tool(
            "get_corridor",
            "Percentile corridor for a collection, or a Pro custom group. The collection response has at most three example labels.",
            json!({
                "type": "object",
                "properties": {
                    "collection_slug": { "type": "string" },
                    "track_ids": { "type": "array", "items": { "type": "string" } },
                    "isrcs": { "type": "array", "items": { "type": "string" } },
                    "local_vectors": { "type": "array" }
                }
            }),
        ),
        tool(
            "compare_bounce",
            concat!(
                "Measure a local bounce and optional stems, then compare statistics to a catalog target. stem_paths and gain_override_db stay on this machine until only vectors are posted. ",
                "Commercial references are finished masters; use mode=\"mix\" for unmastered mixes/pre-masters (or if integrated_lufs < -11.5, true_peak_dbtp < -0.8, or filename says mix/pre-master) and treat headroom_summary as remaining mastering margin, not errors. Read clusters[] first (3–5 Mid/Side moves) instead of raw 1/3-octaves; treat p25–p75 as the core pocket and don't chase p50. Ignore benign one-sided info flags (tight mono <120 Hz phase, clean sub HPF roll-off, cleaner true peak) and separate Measurements from Interpretation."
            ),
            json!({
                "type": "object",
                "properties": {
                    "bounce_path": { "type": "string" },
                    "target": { "type": "object" },
                    "stem_paths": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": { "type": "string" },
                                "role": { "type": "string" },
                                "path": { "type": "string" }
                            },
                            "required": ["name", "role", "path"]
                        }
                    },
                    "detail": { "type": "string" },
                    "gain_override_db": { "type": "number" },
                    "aac_check": { "type": "boolean" },
                    "mode": { "type": "string", "enum": ["mix", "master"] }
                },
                "required": ["bounce_path", "target"]
            }),
        ),
        tool(
            "find_similar_references",
            "Rank catalog tracks by distance. The response is metadata only.",
            json!({
                "type": "object",
                "properties": {
                    "vector": { "type": "object" },
                    "genre": { "type": "string" },
                    "era": { "type": "string" },
                    "loudness_tier": { "type": "string" },
                    "limit": { "type": "integer" },
                    "mode": { "type": "string", "enum": ["mix", "master"] }
                },
                "required": ["vector"]
            }),
        ),
        tool(
            "request_album_ingest",
            "Queue a Reference Album Ingest, or poll one by request_id. The API does not download audio.",
            json!({
                "type": "object",
                "properties": {
                    "artist": { "type": "string" },
                    "album": { "type": "string" },
                    "payment_ref": { "type": "string" },
                    "upc": { "type": "string" },
                    "musicbrainz_release_id": { "type": "string" },
                    "request_id": { "type": "string" }
                }
            }),
        ),
    ]
}

fn tool(name: &str, description: &str, schema: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": schema
    })
}

fn detail_of(value: &str) -> Result<Detail, String> {
    match value {
        "core" | "compact" => Ok(Detail::Compact),
        "fine" => Ok(Detail::Fine),
        other => Err(format!(
            "detail must be core, compact, or fine (got {other})"
        )),
    }
}

fn required_str(arguments: &Value, key: &str) -> Result<String, String> {
    arguments
        .get(key)
        .and_then(|value| value.as_str())
        .filter(|value| !value.is_empty())
        .map(|value| value.to_string())
        .ok_or_else(|| format!("{key} is required"))
}

fn string_arg(arguments: &Value, key: &str) -> String {
    arguments
        .get(key)
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .to_string()
}

fn number_arg(arguments: &Value, key: &str) -> String {
    arguments
        .get(key)
        .and_then(|value| value.as_u64().or_else(|| value.as_i64().map(|n| n as u64)))
        .map(|value| value.to_string())
        .unwrap_or_default()
}

fn optional_f64(arguments: &Value, key: &str) -> Result<Option<f64>, String> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_f64()
            .map(Some)
            .ok_or_else(|| format!("{key} must be a number")),
    }
}

fn array_len(value: &Value) -> usize {
    value.as_array().map(|items| items.len()).unwrap_or(0)
}

fn empty_to_null(value: String) -> Value {
    if value.is_empty() {
        Value::Null
    } else {
        json!(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialize_serves_approved_interpreter_instructions() {
        let result = initialize(&json!({}));
        let instructions = result["instructions"].as_str().unwrap();
        assert!(instructions.contains("Measure, Never Pretend to Listen"));
        assert!(instructions.contains("clusters[]"));
        assert!(instructions.contains("bus_stems[]"));
        assert!(instructions.contains("n_references"));
        assert!(instructions.contains("compare_revisions"));
        assert!(instructions.contains("stem_integrity"));
        assert!(instructions.contains("Bus Stem Analysis & Sum-Check Diagnostics"));
        assert!(instructions.contains("gain_offset_db"));
        assert!(instructions.contains("null_residual_db"));
        assert!(instructions.contains("cloud_band_backup"));
        assert!(instructions.contains("power_share_pct"));
        assert!(instructions.contains("Non-deterministic sources"));
        assert!(instructions.contains("won't raise a duplicate flag"));
        assert!(instructions.contains("Fix the export first only when"));
        assert!(instructions.contains("DAW Screenshots & Timing / Bar Alignment"));
        assert!(instructions.contains("Arrangement vs. Mix Fixes (Bus Stems & DAW Timelines)"));
        assert!(instructions.contains("3+ harmonic buses crowding the same band"));
        assert!(instructions.contains("Flat verse-to-chorus lift"));
        assert!(instructions.contains("Empty frequency register"));
        assert!(instructions.contains("Poor `low_end_recovery` across Bass + Kick + Keys/Synths"));
        assert!(instructions.contains("Mid-channel crowding around the lead vocal"));
        assert!(instructions.contains("zoomed-out screenshot of their DAW arrangement/timeline"));
        assert!(instructions.contains("mix-stage edits"));
        assert!(instructions.contains("tracking/production edits"));
        assert_eq!(instructions, INTERPRETER_INSTRUCTIONS);
    }

    #[test]
    fn tools_list_includes_compare_bounce_guardrails() {
        let listed = dispatch(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#).unwrap();
        let payload: Value = serde_json::from_str(&listed).unwrap();
        let tools = payload["result"]["tools"].as_array().unwrap();
        let compare = tools
            .iter()
            .find(|tool| tool["name"] == "compare_bounce")
            .unwrap();
        let description = compare["description"].as_str().unwrap();
        assert!(description.contains(COMPARE_BOUNCE_GUARDRAIL));
        assert!(description.contains("mode=\"mix\""));
        assert!(description.contains("integrated_lufs < -11.5"));
        assert!(description.contains("true_peak_dbtp < -0.8"));
        assert!(description.contains("headroom_summary"));
        assert!(description.contains("clusters[]"));
        assert!(description.contains("p25–p75"));
        assert!(description.contains("don't chase p50"));
        assert!(description.contains("Measurements"));
        assert!(description.contains("Interpretation"));
    }
}

fn url_path(value: &str) -> String {
    value
        .chars()
        .map(|ch| match ch {
            '/' | ' ' | '?' | '#' | '%' => format!("%{:02X}", ch as u32),
            _ => ch.to_string(),
        })
        .collect()
}

fn rpc_result(id: Value, result: Value) -> String {
    serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    }))
    .unwrap_or_else(|_| {
        "{\"jsonrpc\":\"2.0\",\"error\":{\"code\":-32603,\"message\":\"encode\"}}".into()
    })
}

fn rpc_error(id: Value, code: i32, message: &str) -> String {
    serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    }))
    .unwrap_or_else(|_| {
        "{\"jsonrpc\":\"2.0\",\"error\":{\"code\":-32603,\"message\":\"encode\"}}".into()
    })
}
