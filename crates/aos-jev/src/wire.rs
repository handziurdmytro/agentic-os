use std::collections::BTreeMap;

use aos_core::MicroUsd;
use aos_model::{ChoiceOption, Decision, DecisionValue, Question, QuestionKind};
use serde::ser::{SerializeMap, Serializer};
use serde::{Deserialize, Serialize};

use crate::{Error, MODEL, REVERSED_SUFFIX, Result};

#[derive(Serialize)]
struct Request<'a> {
    model: &'a str,
    state: State<'a>,
    questions: Questions<'a>,
}

#[derive(Serialize)]
struct State<'a> {
    evidence: &'a [String],
}

struct Questions<'a>(Vec<(String, WireQuestion<'a>)>);

impl Serialize for Questions<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        let mut m = s.serialize_map(Some(self.0.len()))?;
        for (k, v) in &self.0 {
            m.serialize_entry(k, v)?;
        }
        m.end()
    }
}

#[derive(Serialize)]
struct WireQuestion<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(skip_serializing_if = "str::is_empty")]
    instructions: &'a str,
    #[serde(skip_serializing_if = "Criteria::is_none")]
    criteria: Criteria<'a>,
}

enum Criteria<'a> {
    None,
    YesNo { yes: &'a str, no: &'a str },
    Options(Vec<&'a ChoiceOption>),
    Levels(&'a [String]),
}

impl Criteria<'_> {
    fn is_none(&self) -> bool {
        matches!(self, Criteria::None)
    }
}

#[derive(Serialize)]
struct Criterion<'a> {
    #[serde(skip_serializing_if = "str::is_empty")]
    what: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    not_for: Option<&'a str>,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    examples: &'a [String],
}

impl Serialize for Criteria<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Criteria::None => s.serialize_none(),
            Criteria::YesNo { yes, no } => {
                let mut m = s.serialize_map(Some(2))?;
                m.serialize_entry("true", yes)?;
                m.serialize_entry("false", no)?;
                m.end()
            }
            Criteria::Options(options) => {
                let mut m = s.serialize_map(Some(options.len()))?;
                for o in options {
                    let bare = o.what.is_empty() && o.not_for.is_none() && o.examples.is_empty();
                    if bare {
                        m.serialize_entry(&o.name, &())?;
                    } else {
                        m.serialize_entry(
                            &o.name,
                            &Criterion {
                                what: &o.what,
                                not_for: o.not_for.as_deref(),
                                examples: &o.examples,
                            },
                        )?;
                    }
                }
                m.end()
            }
            Criteria::Levels(levels) => levels.serialize(s),
        }
    }
}

pub(crate) fn encode(q: &Question) -> Result<Vec<u8>> {
    let mut questions = Vec::new();
    match &q.kind {
        QuestionKind::YesNo { yes, no } => {
            let criteria = if yes.is_empty() && no.is_empty() {
                Criteria::None
            } else {
                Criteria::YesNo { yes, no }
            };
            questions.push((
                q.name.clone(),
                WireQuestion {
                    kind: "noul",
                    instructions: &q.prompt,
                    criteria,
                },
            ));
        }
        QuestionKind::Choice { options } => {
            let forward: Vec<&ChoiceOption> = options.iter().collect();
            let reversed: Vec<&ChoiceOption> = options.iter().rev().collect();
            for (name, order) in [
                (q.name.clone(), forward),
                (format!("{}{REVERSED_SUFFIX}", q.name), reversed),
            ] {
                questions.push((
                    name,
                    WireQuestion {
                        kind: "choice",
                        instructions: &q.prompt,
                        criteria: Criteria::Options(order),
                    },
                ));
            }
        }
        QuestionKind::Score { levels } => {
            questions.push((
                q.name.clone(),
                WireQuestion {
                    kind: "score",
                    instructions: &q.prompt,
                    criteria: Criteria::Levels(levels),
                },
            ));
        }
        _ => return Err(Error::Question("unknown question kind".to_owned())),
    }
    let req = Request {
        model: MODEL,
        state: State {
            evidence: &q.evidence,
        },
        questions: Questions(questions),
    };
    serde_json::to_vec(&req)
        .map_err(|e| Error::Question(format!("encode failed ({:?})", e.classify())))
}

#[derive(Deserialize, Default)]
struct Response {
    #[serde(default)]
    answers: BTreeMap<String, Answer>,
    #[serde(default)]
    usage: Usage,
}

#[derive(Deserialize, Default)]
struct Usage {
    #[serde(default)]
    input_tokens: u64,
}

#[derive(Deserialize, Default)]
struct Answer {
    #[serde(default)]
    probabilities: BTreeMap<String, f64>,
    #[serde(default)]
    noul: Option<f64>,
}

fn unusable(q: &Question, why: &str) -> Error {
    Error::Unusable(format!("{why} for {:?}", q.name))
}

fn probability(p: f64) -> Option<f64> {
    (p.is_finite() && (0.0..=1.0).contains(&p)).then_some(p)
}

fn argmax<'a>(probs: impl Iterator<Item = (&'a String, f64)>) -> Option<(&'a String, f64)> {
    probs.fold(None, |best, (k, p)| match best {
        Some((_, bp)) if bp >= p => best,
        _ => Some((k, p)),
    })
}

pub(crate) fn decode(q: &Question, data: &[u8]) -> Result<(Decision, u64)> {
    let resp: Response = serde_json::from_slice(data)
        .map_err(|e| Error::Unusable(format!("response is not valid JSON ({:?})", e.classify())))?;
    let answer = |name: &str| {
        resp.answers
            .get(name)
            .ok_or_else(|| Error::Unusable(format!("no answer for {name:?}")))
    };
    let (value, probability, probabilities) = match &q.kind {
        QuestionKind::YesNo { .. } => {
            let p = answer(&q.name)?
                .noul
                .and_then(probability)
                .ok_or_else(|| unusable(q, "bad yes/no"))?;
            let probs = BTreeMap::from([("yes".to_owned(), p), ("no".to_owned(), 1.0 - p)]);
            (DecisionValue::Yes(p >= 0.5), p, probs)
        }
        QuestionKind::Choice { options } => {
            let forward = answer(&q.name)?;
            let reversed = answer(&format!("{}{REVERSED_SUFFIX}", q.name))?;
            if forward.probabilities.is_empty() || reversed.probabilities.is_empty() {
                return Err(unusable(q, "empty choice"));
            }
            let mut probs = BTreeMap::new();
            for o in options {
                let a = forward.probabilities.get(&o.name).copied().unwrap_or(0.0);
                let b = reversed.probabilities.get(&o.name).copied().unwrap_or(0.0);
                let p = probability(a)
                    .zip(probability(b))
                    .ok_or_else(|| unusable(q, "bad probability"))?;
                probs.insert(o.name.clone(), (p.0 + p.1) / 2.0);
            }
            let (name, p) = argmax(probs.iter().map(|(k, v)| (k, *v)))
                .ok_or_else(|| unusable(q, "empty choice"))?;
            (DecisionValue::Choice(name.clone()), p, probs)
        }
        QuestionKind::Score { levels } => {
            let a = answer(&q.name)?;
            if a.probabilities.is_empty() {
                return Err(unusable(q, "empty score"));
            }
            let mut probs = BTreeMap::new();
            let mut best: Option<(u8, f64)> = None;
            for (i, level) in levels.iter().enumerate() {
                let p = a.probabilities.get(&i.to_string()).copied().unwrap_or(0.0);
                let p = probability(p).ok_or_else(|| unusable(q, "bad probability"))?;
                probs.insert(level.clone(), p);
                let i = u8::try_from(i).map_err(|_| unusable(q, "too many levels"))?;
                if best.is_none_or(|(_, bp)| p > bp) {
                    best = Some((i, p));
                }
            }
            let (i, p) = best.ok_or_else(|| unusable(q, "empty score"))?;
            (DecisionValue::Score(i), p, probs)
        }
        _ => return Err(Error::Question("unknown question kind".to_owned())),
    };
    Ok((
        Decision {
            question: q.name.clone(),
            value,
            probability,
            probabilities,
            backend: String::new(),
            cost: MicroUsd(0),
        },
        resp.usage.input_tokens,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn opt(name: &str, what: &str) -> ChoiceOption {
        ChoiceOption {
            name: name.into(),
            what: what.into(),
            not_for: None,
            examples: Vec::new(),
        }
    }

    fn choice() -> Question {
        Question {
            name: "route".into(),
            kind: QuestionKind::Choice {
                options: vec![opt("zeta", "last letter"), opt("alpha", "")],
            },
            prompt: "Where?".into(),
            evidence: vec!["text".into()],
        }
    }

    #[test]
    fn choice_is_sent_in_both_orders_and_order_is_kept() {
        let body = String::from_utf8(encode(&choice()).unwrap()).unwrap();
        let fwd = body.find("\"route\":").unwrap();
        let rev = body.find("\"route__reversed\":").unwrap();
        let fwd_part = &body[fwd..rev];
        let rev_part = &body[rev..];
        assert!(fwd_part.find("zeta").unwrap() < fwd_part.find("alpha").unwrap());
        assert!(rev_part.find("alpha").unwrap() < rev_part.find("zeta").unwrap());
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["model"], MODEL);
        assert_eq!(v["state"], json!({"evidence": ["text"]}));
        assert_eq!(v["questions"]["route"]["type"], "choice");
        assert_eq!(v["questions"]["route"]["instructions"], "Where?");
        assert_eq!(v["questions"]["route"]["criteria"]["alpha"], Value::Null);
        assert_eq!(
            v["questions"]["route"]["criteria"]["zeta"],
            json!({"what": "last letter"})
        );
    }

    #[test]
    fn yes_no_and_score_encode_like_mneme() {
        let yn = Question::yes_no("done", "Done?", "yes it is", "no", vec![]);
        let v: Value = serde_json::from_slice(&encode(&yn).unwrap()).unwrap();
        assert_eq!(v["questions"]["done"]["type"], "noul");
        assert_eq!(
            v["questions"]["done"]["criteria"],
            json!({"true": "yes it is", "false": "no"})
        );
        let bare = Question::yes_no("done", "Done?", "", "", vec![]);
        let v: Value = serde_json::from_slice(&encode(&bare).unwrap()).unwrap();
        assert!(v["questions"]["done"].get("criteria").is_none());
        let score = Question {
            name: "s".into(),
            kind: QuestionKind::Score {
                levels: vec!["lo".into(), "hi".into()],
            },
            prompt: String::new(),
            evidence: vec![],
        };
        let v: Value = serde_json::from_slice(&encode(&score).unwrap()).unwrap();
        assert_eq!(v["questions"]["s"]["criteria"], json!(["lo", "hi"]));
        assert!(v["questions"]["s"].get("instructions").is_none());
    }

    #[test]
    fn choice_averages_both_orders() {
        let body = json!({
            "answers": {
                "route": {"type": "choice", "choice": "zeta", "probabilities": {"zeta": 0.6, "alpha": 0.4}},
                "route__reversed": {"type": "choice", "choice": "alpha", "probabilities": {"zeta": 0.2, "alpha": 0.8}}
            },
            "usage": {"input_tokens": 77}
        });
        let (d, tokens) = decode(&choice(), body.to_string().as_bytes()).unwrap();
        assert_eq!(tokens, 77);
        assert_eq!(d.value, DecisionValue::Choice("alpha".into()));
        assert!((d.probability - 0.6).abs() < 1e-9);
        assert!((d.probabilities["zeta"] - 0.4).abs() < 1e-9);
    }

    #[test]
    fn missing_or_bad_answers_are_unusable() {
        let only_forward = json!({"answers": {"route": {"probabilities": {"zeta": 1.0}}}});
        assert!(matches!(
            decode(&choice(), only_forward.to_string().as_bytes()),
            Err(Error::Unusable(_))
        ));
        let yn = Question::yes_no("done", "Done?", "", "", vec![]);
        let bad = json!({"answers": {"done": {"noul": 3.0}}});
        assert!(matches!(
            decode(&yn, bad.to_string().as_bytes()),
            Err(Error::Unusable(_))
        ));
        assert!(matches!(decode(&yn, b"<html>"), Err(Error::Unusable(_))));
        let ok =
            json!({"answers": {"done": {"type": "noul", "noul": 0.25, "extra": 1}}, "new": true});
        let (d, tokens) = decode(&yn, ok.to_string().as_bytes()).unwrap();
        assert_eq!(d.value, DecisionValue::Yes(false));
        assert!((d.probability - 0.25).abs() < 1e-9);
        assert_eq!(tokens, 0);
    }

    #[test]
    fn score_picks_most_likely_level() {
        let q = Question {
            name: "s".into(),
            kind: QuestionKind::Score {
                levels: vec!["lo".into(), "mid".into(), "hi".into()],
            },
            prompt: String::new(),
            evidence: vec![],
        };
        let body = json!({"answers": {"s": {"score": 1.6, "probabilities": {"0": 0.1, "1": 0.2, "2": 0.7}}}});
        let (d, _) = decode(&q, body.to_string().as_bytes()).unwrap();
        assert_eq!(d.value, DecisionValue::Score(2));
        assert!((d.probabilities["mid"] - 0.2).abs() < 1e-9);
    }
}
