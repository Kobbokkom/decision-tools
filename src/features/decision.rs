use std::{collections::BTreeMap, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const ENDPOINT: &str = "https://openrouter.ai/api/alpha/decisions";
const CHAT_ENDPOINT: &str = "https://openrouter.ai/api/v1/chat/completions";
const MAX_RESPONSE: usize = 128 * 1024;
const MAX_IMAGE_BYTES: usize = 512 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Question {
    Choice {
        instructions: String,
        criteria: BTreeMap<String, String>,
    },
    Noul {
        instructions: String,
    },
    Score {
        instructions: String,
        criteria: Vec<String>,
    },
    Box {
        instructions: String,
    },
}

impl Question {
    pub fn validate(&self) -> Result<()> {
        self.validate_with(16)
    }

    /// Choice and score questions normally offer at most 16 criteria; local tools raise the bound.
    fn validate_with(&self, max_criteria: usize) -> Result<()> {
        let instructions = match self {
            Self::Choice {
                instructions,
                criteria,
            } => {
                ensure!(
                    (2..=max_criteria).contains(&criteria.len())
                        && criteria.iter().all(|(label, text)| !label.trim().is_empty()
                            && label.len() <= 80
                            && valid_text(text)),
                    "choice requires 2 to {max_criteria} named criteria"
                );
                instructions
            }
            Self::Noul { instructions } | Self::Box { instructions } => instructions,
            Self::Score {
                instructions,
                criteria,
            } => {
                ensure!(
                    (2..=max_criteria).contains(&criteria.len())
                        && criteria.iter().all(|text| valid_text(text)),
                    "score requires 2 to {max_criteria} ordered criteria"
                );
                instructions
            }
        };
        ensure!(valid_text(instructions), "invalid decision instructions");
        Ok(())
    }

    fn validate_answer(&self, answer: &Value) -> Result<()> {
        match self {
            Self::Choice { criteria, .. } => {
                ensure!(
                    answer["type"] == "choice"
                        && answer["choice"]
                            .as_str()
                            .is_some_and(|key| criteria.contains_key(key)),
                    "invalid choice answer"
                );
            }
            Self::Noul { .. } => {
                ensure!(
                    answer["type"] == "noul"
                        && answer["noul"]
                            .as_f64()
                            .is_some_and(|p| (0.0..=1.0).contains(&p)),
                    "invalid yes/no probability"
                );
            }
            Self::Score { criteria, .. } => {
                let max = (criteria.len() - 1) as f64;
                ensure!(
                    answer["type"] == "score"
                        && answer["score"]
                            .as_f64()
                            .is_some_and(|score| (0.0..=max).contains(&score)),
                    "invalid score answer"
                );
            }
            Self::Box { .. } => {
                let coordinates = &answer["box"];
                let fraction = |value: &Value| value.as_f64().filter(|n| (0.0..=1.0).contains(n));
                ensure!(
                    answer["type"] == "box"
                        && (answer["confidence"].is_null()
                            || fraction(&answer["confidence"]).is_some())
                        && fraction(&coordinates["left"])
                            .zip(fraction(&coordinates["right"]))
                            .is_some_and(|(left, right)| left < right)
                        && fraction(&coordinates["top"])
                            .zip(fraction(&coordinates["bottom"]))
                            .is_some_and(|(top, bottom)| top < bottom),
                    "invalid box answer"
                );
            }
        }
        Ok(())
    }

    fn demo_answer(&self) -> Value {
        match self {
            Self::Choice { criteria, .. } => {
                json!({"type":"choice", "choice":criteria.keys().next(), "confidence":1.0})
            }
            Self::Noul { .. } => json!({"type":"noul", "noul":1.0, "confidence":1.0}),
            Self::Score { .. } => json!({"type":"score", "score":0.0, "confidence":1.0}),
            Self::Box { .. } => json!({
                "type":"box", "box":{"top":0.0,"bottom":1.0,"left":0.0,"right":1.0},
                "confidence":1.0
            }),
        }
    }
}

fn valid_text(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= 4096
}

fn validate_image(url: &str) -> Result<()> {
    let (header, data) = url.split_once(',').context("expected an image data URL")?;
    let signature: &[u8] = match header {
        "data:image/png;base64" => b"\x89PNG\r\n\x1a\n",
        "data:image/jpeg;base64" => b"\xff\xd8\xff",
        _ => bail!("image must be an inline base64 PNG or JPEG data URL"),
    };
    ensure!(
        data.len() <= MAX_IMAGE_BYTES.div_ceil(3) * 4,
        "image exceeds 512 KiB"
    );
    let bytes = STANDARD.decode(data).context("invalid image base64")?;
    ensure!(bytes.len() <= MAX_IMAGE_BYTES, "image exceeds 512 KiB");
    ensure!(
        bytes.starts_with(signature),
        "image does not match its MIME type"
    );
    Ok(())
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DecideRequest {
    /// Relevant text or JSON evidence. Use an empty string if the image is the only evidence. Do not include secrets.
    pub evidence: Value,
    /// One inline base64 PNG or JPEG data URL, up to 512 KiB decoded. Required for box questions.
    /// The default Box model (Jev) requires 256–1,568 pixels per side and at least 78,400 pixels total.
    pub image: Option<String>,
    pub questions: BTreeMap<String, Question>,
    /// Set only after confirming that OpenRouter may receive the evidence and any image.
    pub allow_provider: bool,
}

#[derive(Clone)]
pub enum Decision {
    Demo,
    OpenRouter {
        client: reqwest::Client,
        model: String,
        box_model: String,
        key: String,
    },
}

impl Decision {
    pub fn openrouter(model: String, box_model: String, key: String) -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(25))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self::OpenRouter {
            client,
            model,
            box_model,
            key,
        })
    }

    pub async fn decide(&self, request: DecideRequest) -> Result<Value> {
        self.decide_at(request, ENDPOINT, 16).await
    }

    /// Same call for local tools whose choices list every element on a page.
    pub async fn decide_wide(&self, request: DecideRequest) -> Result<Value> {
        self.decide_at(request, ENDPOINT, 256).await
    }

    /// Use another decision model for the local tools.
    pub fn with_model(&self, model: &str) -> Self {
        match self {
            Self::Demo => Self::Demo,
            Self::OpenRouter {
                client,
                box_model,
                key,
                ..
            } => Self::OpenRouter {
                client: client.clone(),
                model: model.to_owned(),
                box_model: box_model.clone(),
                key: key.clone(),
            },
        }
    }

    /// One short chat completion that returns a JSON object, for text the decisions API cannot write.
    pub async fn complete_json(&self, model: &str, system: &str, user: &Value) -> Result<Value> {
        let Self::OpenRouter { client, key, .. } = self else {
            bail!("text generation is unavailable in demo mode");
        };
        let response = client
            .post(CHAT_ENDPOINT)
            .bearer_auth(key)
            .json(&json!({
                "model": model, "max_tokens": 1024,
                "response_format": {"type": "json_object"},
                "reasoning": {"enabled": false},
                "messages": [
                    {"role": "system", "content": system},
                    {"role": "user", "content": user.to_string()},
                ],
            }))
            .send()
            .await
            .context("OpenRouter chat request failed")?;
        ensure!(
            response.status().is_success(),
            "OpenRouter chat returned HTTP {} for model {model}",
            response.status().as_u16()
        );
        let body: Value = response
            .json()
            .await
            .context("invalid OpenRouter chat JSON")?;
        let text = body["choices"][0]["message"]["content"]
            .as_str()
            .context("missing chat content")?;
        serde_json::from_str(text).context("chat content is not JSON")
    }

    async fn decide_at(
        &self,
        request: DecideRequest,
        endpoint: &str,
        max_criteria: usize,
    ) -> Result<Value> {
        ensure!(
            (1..=16).contains(&request.questions.len())
                && request.questions.keys().all(|key| crate::valid_id(key)),
            "provide 1 to 16 named questions"
        );
        for question in request.questions.values() {
            question.validate_with(max_criteria)?;
        }
        let has_box = request
            .questions
            .values()
            .any(|question| matches!(question, Question::Box { .. }));
        ensure!(
            !has_box || request.image.is_some(),
            "box questions require an image"
        );
        // 일반 JSON 증거는 문자열로 전달해 내부 URL이 이미지로 해석되지 않게 한다.
        let evidence = match request.evidence {
            Value::String(text) => text,
            evidence => serde_json::to_string(&evidence)?,
        };
        ensure!(
            (request.image.is_some() || !evidence.trim().is_empty()) && evidence.len() <= 64 * 1024,
            "evidence must contain 1 to 65536 bytes"
        );
        if let Some(url) = &request.image {
            validate_image(url)?;
        }
        if let Self::Demo = self {
            let answers: BTreeMap<_, _> = request
                .questions
                .iter()
                .map(|(id, question)| (id, question.demo_answer()))
                .collect();
            return Ok(json!({
                "model": "demo", "answers": answers, "usage": {"cost": 0}
            }));
        }
        ensure!(
            request.allow_provider,
            "OpenRouter evidence requires allow_provider"
        );
        let Self::OpenRouter {
            client,
            model,
            box_model,
            key,
        } = self
        else {
            unreachable!()
        };
        let model = if has_box { box_model } else { model };
        let state = if let Some(url) = request.image {
            let mut parts = Vec::with_capacity(2);
            if !evidence.trim().is_empty() {
                parts.push(Value::String(evidence));
            }
            parts.push(json!({"type":"image_url", "image_url":{"url":url}}));
            Value::Array(parts)
        } else {
            Value::String(evidence)
        };
        let mut response = client
            .post(endpoint)
            .bearer_auth(key)
            .json(&json!({"model":model, "state":state, "questions":request.questions}))
            .send()
            .await
            .context("OpenRouter request failed")?;
        if !response.status().is_success() {
            bail!(
                "OpenRouter returned HTTP {} for model {model}",
                response.status().as_u16()
            );
        }
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .context("OpenRouter response failed")?
        {
            ensure!(
                body.len() + chunk.len() <= MAX_RESPONSE,
                "OpenRouter response exceeds limit"
            );
            body.extend_from_slice(&chunk);
        }
        let value: Value = serde_json::from_slice(&body).context("invalid OpenRouter JSON")?;
        let answers = value["answers"]
            .as_object()
            .context("missing decision answers")?;
        let mut validated = serde_json::Map::new();
        for (id, question) in &request.questions {
            let answer = answers
                .get(id)
                .context("missing requested decision answer")?;
            let answer = if answer["type"] == "refusal" {
                json!({"type": "refusal"})
            } else {
                question.validate_answer(answer)?;
                answer.clone()
            };
            validated.insert(id.clone(), answer);
        }
        Ok(json!({"model": value["model"], "answers": validated, "usage": value["usage"]}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_data_url() -> String {
        let png = include_bytes!("../../tests/fixtures/box.png");
        format!("data:image/png;base64,{}", STANDARD.encode(png))
    }

    #[test]
    fn rejects_unsupported_provider_answers() {
        let question = Question::Noul {
            instructions: "Healthy?".into(),
        };
        assert!(
            question
                .validate_answer(&json!({"type":"refusal"}))
                .is_err()
        );
        assert!(
            question
                .validate_answer(&json!({"type":"noul","noul":1.2}))
                .is_err()
        );
        assert!(
            question
                .validate_answer(&json!({"type":"noul","noul":0.75}))
                .is_ok()
        );
    }

    #[test]
    fn wide_choices_are_a_local_tool_allowance() {
        let wide = Question::Choice {
            instructions: "Which?".into(),
            criteria: (0..100)
                .map(|i| (i.to_string(), "option".to_owned()))
                .collect(),
        };
        assert!(wide.validate().is_err());
        assert!(wide.validate_with(256).is_ok());
    }

    #[tokio::test]
    async fn unapproved_evidence_is_rejected_before_http() {
        let result = Decision::openrouter("model".into(), "box-model".into(), "unused".into())
            .unwrap()
            .decide(DecideRequest {
                evidence: json!("private"),
                image: Some(png_data_url()),
                questions: BTreeMap::from([(
                    "check".into(),
                    Question::Box {
                        instructions: "Find the target.".into(),
                    },
                )]),
                allow_provider: false,
            })
            .await;
        assert_eq!(
            result.unwrap_err().to_string(),
            "OpenRouter evidence requires allow_provider"
        );
    }

    #[test]
    fn rejects_invalid_images_and_boxes() {
        assert!(validate_image(&png_data_url()).is_ok());
        for invalid in [
            "https://example.com/image.jpg",
            "data:image/png;base64,%%%",
            "data:image/png;base64,dGV4dA==",
            "data:image/jpeg;base64,iVBORw0KGgo=",
        ] {
            assert!(validate_image(invalid).is_err(), "accepted {invalid}");
        }
        let mut oversized = vec![0; MAX_IMAGE_BYTES + 1];
        oversized[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        assert!(
            validate_image(&format!(
                "data:image/png;base64,{}",
                STANDARD.encode(oversized)
            ))
            .is_err()
        );

        let question = Question::Box {
            instructions: "Find the target.".into(),
        };
        let valid = json!({"type":"box", "box":{"top":0.1,"bottom":0.8,"left":0.3,"right":0.7}, "confidence":0.9});
        assert!(question.validate_answer(&valid).is_ok());
        let mut inverted = valid.clone();
        inverted["box"]["left"] = json!(0.8);
        assert!(question.validate_answer(&inverted).is_err());
        let mut out_of_bounds = valid.clone();
        out_of_bounds["box"]["bottom"] = json!(1.1);
        assert!(question.validate_answer(&out_of_bounds).is_err());
        for confidence in [json!(1.1), json!("0.9")] {
            let mut invalid_confidence = valid.clone();
            invalid_confidence["confidence"] = confidence;
            assert!(question.validate_answer(&invalid_confidence).is_err());
        }
    }

    #[tokio::test]
    async fn openrouter_wire_contract_preserves_answer_and_cost() -> Result<()> {
        use axum::{Json, Router, http::HeaderMap, routing::post};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = format!("http://{}/decisions", listener.local_addr()?);
        let app = Router::new().route(
            "/decisions",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(headers["authorization"], "Bearer test-key");
                assert_eq!(body["model"], "liquid/d1.2-ultra");
                assert_eq!(body["state"], r#"{"ready":true}"#);
                assert_eq!(body["questions"]["healthy"]["type"], "noul");
                Json(json!({
                    "model":"liquid/d1.2-ultra",
                    "answers":{
                        "healthy":{"type":"noul","noul":0.92},
                        "declined":{"type":"refusal","noul":0.99}
                    },
                    "usage":{"input_tokens":8,"output_tokens":0,"cost":0.000001}
                }))
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let response = Decision::openrouter(
            "liquid/d1.2-ultra".into(),
            "box-model".into(),
            "test-key".into(),
        )?
        .decide_at(
            DecideRequest {
                evidence: json!({"ready":true}),
                image: None,
                questions: BTreeMap::from([
                    (
                        "healthy".into(),
                        Question::Noul {
                            instructions: "Is the sample healthy?".into(),
                        },
                    ),
                    (
                        "declined".into(),
                        Question::Noul {
                            instructions: "Is the next item available?".into(),
                        },
                    ),
                ]),
                allow_provider: true,
            },
            &endpoint,
            16,
        )
        .await;
        server.abort();
        let response = response?;
        assert_eq!(response["answers"]["healthy"]["noul"], 0.92);
        assert_eq!(response["answers"]["declined"], json!({"type":"refusal"}));
        assert_eq!(response["usage"]["cost"], 0.000001);
        Ok(())
    }

    #[tokio::test]
    async fn box_routes_the_image_and_companion_questions_to_the_box_model() -> Result<()> {
        use axum::{Json, Router, routing::post};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = format!("http://{}/decisions", listener.local_addr()?);
        let app = Router::new().route("/decisions", post(|Json(body): Json<Value>| async move {
            assert_eq!(body["model"], "custom/box");
            assert_eq!(body["state"], json!(["Sample image", {"type":"image_url","image_url":{"url":png_data_url()}}]));
            assert_eq!(body["questions"]["target"], json!({"type":"box","instructions":"Find the target."}));
            assert_eq!(body["questions"]["present"]["type"], "noul");
            Json(json!({"model":"custom/box", "answers":{
                "target":{"type":"box","box":{"top":0.1,"bottom":0.8,"left":0.3,"right":0.7},"confidence":null},
                "secondary":{"type":"box","box":{"top":0.1,"bottom":0.8,"left":0.3,"right":0.7}},
                "present":{"type":"noul","noul":0.95}
            }}))
        }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let response = Decision::openrouter(
            "custom/decision".into(),
            "custom/box".into(),
            "test-key".into(),
        )?
        .decide_at(
            DecideRequest {
                evidence: json!("Sample image"),
                image: Some(png_data_url()),
                questions: BTreeMap::from([
                    (
                        "target".into(),
                        Question::Box {
                            instructions: "Find the target.".into(),
                        },
                    ),
                    (
                        "secondary".into(),
                        Question::Box {
                            instructions: "Find the secondary target.".into(),
                        },
                    ),
                    (
                        "present".into(),
                        Question::Noul {
                            instructions: "Is the target present?".into(),
                        },
                    ),
                ]),
                allow_provider: true,
            },
            &endpoint,
            16,
        )
        .await;
        server.abort();
        let response = response?;
        assert_eq!(response["answers"]["target"]["box"]["right"], 0.7);
        assert_eq!(
            response["answers"]["target"].get("confidence"),
            Some(&Value::Null)
        );
        assert_eq!(response["answers"]["secondary"].get("confidence"), None);
        assert_eq!(response["answers"]["present"]["noul"], 0.95);
        Ok(())
    }
}
