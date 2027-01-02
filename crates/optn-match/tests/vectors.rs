// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

use optn_match::{clear_batch, BatchInput, BatchResult};
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Vector {
    name: String,
    input: BatchInput,
    expected: serde_json::Value,
}

fn load_vectors() -> Vec<(PathBuf, Vector)> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/vectors");
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|p| {
            let text = std::fs::read_to_string(&p).unwrap();
            let v: Vector =
                serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
            (p, v)
        })
        .collect()
}

#[test]
fn at_least_six_vectors() {
    assert!(load_vectors().len() >= 6);
}

#[test]
fn vectors_match_exactly() {
    for (path, v) in load_vectors() {
        let result = clear_batch(&v.input).unwrap_or_else(|e| panic!("{}: {e}", v.name));
        assert_eq!(
            serde_json::to_value(&result).unwrap(),
            v.expected,
            "{} ({})",
            v.name,
            path.display()
        );
        let expected: BatchResult = serde_json::from_value(v.expected.clone()).unwrap();
        assert_eq!(result, expected, "{}", v.name);
    }
}

#[test]
fn vectors_are_order_independent() {
    for (_, v) in load_vectors() {
        let base = clear_batch(&v.input).unwrap();
        let mut reversed = v.input.clone();
        reversed.orders.reverse();
        reversed.cancels.reverse();
        assert_eq!(clear_batch(&reversed).unwrap(), base, "{}", v.name);
        let mut rotated = v.input.clone();
        if !rotated.orders.is_empty() {
            rotated.orders.rotate_left(1);
        }
        assert_eq!(clear_batch(&rotated).unwrap(), base, "{}", v.name);
    }
}
