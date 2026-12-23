//! The output of `claude -p --output-format stream-json
//! --include-partial-messages`, reduced to what Relay's chat shows.

use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    /// A piece of the answer, in order.
    Text(String),
    /// A new message starts: text after a tool call is another paragraph.
    Message,
    /// Claude calls a tool, with its whole input.
    Tool { name: String, input: Value },
    /// The run is over: the whole answer, or why there is none.
    Done(Result<String, String>),
}

pub fn parse_stream(line: &str) -> Vec<StreamEvent> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    match v["type"].as_str() {
        Some("stream_event") => {
            let ev = &v["event"];
            let delta = &ev["delta"];
            if ev["type"] == "message_start" {
                vec![StreamEvent::Message]
            } else if delta["type"] == "text_delta" {
                let t = delta["text"].as_str().unwrap_or_default();
                vec![StreamEvent::Text(t.to_string())]
            } else {
                Vec::new()
            }
        }
        Some("assistant") => v["message"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["type"] == "tool_use")
            .map(|c| StreamEvent::Tool {
                name: c["name"].as_str().unwrap_or_default().to_string(),
                input: c["input"].clone(),
            })
            .collect(),
        Some("result") => vec![StreamEvent::Done(result(&v))],
        _ => Vec::new(),
    }
}

fn result(v: &Value) -> Result<String, String> {
    let text = v["result"].as_str().unwrap_or_default().trim();
    if v["is_error"] != true && v["subtype"] == "success" {
        return Ok(text.to_string());
    }
    let errors: Vec<&str> = v["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let why = [text.to_string(), errors.join("; ")]
        .into_iter()
        .find(|t| !t.is_empty());
    Err(why.unwrap_or_else(|| "Claude stopped without an answer".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use StreamEvent as S;

    #[test]
    fn reads_text_tools_and_the_end() {
        let one = |l: &str| parse_stream(l);
        assert_eq!(
            one(r#"{"type":"stream_event","event":{"type":"message_start","message":{}}}"#),
            [S::Message]
        );
        assert_eq!(
            one(
                r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hay "}}}"#
            ),
            [S::Text("Hay ".into())]
        );
        assert_eq!(
            one(
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"x"},{"type":"tool_use","name":"mcp__relay__sessions","input":{"a":1}}]}}"#
            ),
            [S::Tool {
                name: "mcp__relay__sessions".into(),
                input: serde_json::json!({"a": 1})
            }]
        );
        assert_eq!(
            one(r#"{"type":"result","subtype":"success","is_error":false,"result":" done "}"#),
            [S::Done(Ok("done".into()))]
        );
        for noise in ["", "{", r#"{"type":"system","subtype":"init"}"#] {
            assert!(one(noise).is_empty());
        }
    }

    #[test]
    fn an_error_says_why() {
        let end = |l: &str| match parse_stream(l).remove(0) {
            S::Done(r) => r.unwrap_err(),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            end(
                r#"{"type":"result","subtype":"success","is_error":true,"result":"Please run /login"}"#
            ),
            "Please run /login"
        );
        assert_eq!(
            end(
                r#"{"type":"result","subtype":"error_during_execution","errors":["No conversation found"]}"#
            ),
            "No conversation found"
        );
        assert!(!end(r#"{"type":"result","subtype":"error_max_turns"}"#).is_empty());
    }
}
