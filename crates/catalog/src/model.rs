//! Putting another recommendation model in the place of the one in use:
//! only one that does better, and never without a way back.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use torflix_recommend::Model;

use crate::Folder;

/// What is read of the evaluator's report.
#[derive(Deserialize)]
struct Row {
    task: String,
    method: String,
    gain: Option<Range>,
}

#[derive(Deserialize)]
struct Range {
    mean: f64,
    low: f64,
    high: f64,
}

fn earlier(model: &Path) -> PathBuf {
    model.with_extension("safetensors.previous")
}

/// Why a candidate may not replace the model in use, going by a report of
/// `torflix-evaluate --methods hybrid@OLD,hybrid@NEW --split test`: the gain
/// over the old one must be above zero for certain on dated histories, and
/// no other task may lose for certain.
pub fn objections(report: &str, candidate: &str) -> Result<Vec<String>> {
    let rows: Vec<Row> = serde_json::from_str(report).context("The report cannot be read")?;
    let own: Vec<(&Row, &Range)> = rows
        .iter()
        .filter(|r| r.method == candidate)
        .filter_map(|r| Some((r, r.gain.as_ref()?)))
        .collect();
    let mut wrong = Vec::new();
    match own.iter().find(|(r, _)| r.task == "dated") {
        None => wrong.push("the report does not compare it on dated histories".into()),
        Some((_, gain)) if gain.low <= 0. => wrong.push(format!(
            "it is not surely better on dated histories: {:+.4} ({:+.4} to {:+.4})",
            gain.mean, gain.low, gain.high
        )),
        Some(_) => {}
    }
    for (row, gain) in &own {
        if gain.high < 0. {
            wrong.push(format!("it is worse on {}: {:+.4}", row.task, gain.mean));
        }
    }
    Ok(wrong)
}

/// Replace `model` with `candidate`, keeping the old one beside it.
pub fn promote(candidate: &Path, model: &Path, objections: &[String]) -> Result<()> {
    ensure!(
        objections.is_empty(),
        "The model stays as it is: {}",
        objections.join("; ")
    );
    let new = Model::open(candidate).context("The new model cannot be opened")?;
    ensure!(!new.is_empty(), "The new model knows no titles");
    drop(new);
    if model.exists() {
        fs::copy(model, earlier(model)).context("Cannot keep the old model")?;
    }
    Folder::write(model, &fs::read(candidate)?)?;
    if let Err(e) = Model::open(model) {
        roll_back(model)?;
        return Err(e.context("The new model could not be opened in its place"));
    }
    Ok(())
}

pub fn roll_back(model: &Path) -> Result<()> {
    let old = earlier(model);
    Model::open(&old).context("There is no earlier model to go back to")?;
    fs::rename(&old, model).context("Cannot put the earlier model back")
}

#[cfg(test)]
mod tests {
    use super::*;

    const TINY: &[u8] = include_bytes!("../../recommend/tests/tiny/model.safetensors");

    fn report(low: f64, short: f64) -> String {
        let range = |low: f64| {
            format!(
                "{{\"mean\":{},\"low\":{low},\"high\":{}}}",
                low + 0.01,
                low + 0.02
            )
        };
        format!(
            "[{{\"task\":\"dated\",\"method\":\"new\",\"gain\":{}}},
              {{\"task\":\"short 05\",\"method\":\"new\",\"gain\":{}}},
              {{\"task\":\"dated\",\"method\":\"old\",\"gain\":null}}]",
            range(low),
            range(short)
        )
    }

    #[test]
    fn only_a_model_that_is_surely_better_is_let_in() {
        assert!(objections(&report(0.002, 0.), "new").unwrap().is_empty());
        let unsure = objections(&report(-0.005, 0.), "new").unwrap();
        assert!(unsure[0].contains("not surely better"), "{unsure:?}");
        let worse = objections(&report(0.002, -0.05), "new").unwrap();
        assert!(worse[0].contains("worse on short 05"), "{worse:?}");
        assert_eq!(objections(&report(0.1, 0.1), "nothing").unwrap().len(), 1);
    }

    #[test]
    fn the_old_model_stays_when_the_new_one_will_not_do() {
        let dir = tempfile::tempdir().unwrap();
        let (new, model) = (dir.path().join("new"), dir.path().join("m.safetensors"));
        fs::write(&model, TINY).unwrap();
        fs::write(&new, b"broken").unwrap();
        assert!(promote(&new, &model, &[]).is_err());
        assert_eq!(fs::read(&model).unwrap(), TINY);
        assert!(roll_back(&model).is_err(), "there is nothing to go back to");
        fs::write(&new, TINY).unwrap();
        assert!(promote(&new, &model, &["it is worse".into()]).is_err());
        promote(&new, &model, &[]).unwrap();
        roll_back(&model).unwrap();
        Model::open(&model).unwrap();
    }
}
