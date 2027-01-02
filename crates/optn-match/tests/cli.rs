// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

use std::io::Write;
use std::process::{Command, Stdio};

fn run(args: &[&str], stdin: &str) -> (i32, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_optn-match"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8(out.stdout).unwrap(),
    )
}

fn read(rel: &str) -> serde_json::Value {
    let path = format!("{}/tests/{rel}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn clear_writes_expected_result() {
    let v = read("vectors/04-marginal-rationing.json");
    let (code, out) = run(&["clear"], &v["input"].to_string());
    assert_eq!(code, 0);
    let got: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(got, v["expected"]);
}

#[test]
fn clear_reports_errors_as_json_with_exit_1() {
    let mut v = read("vectors/01-empty-book.json");
    v["input"]["clearingOracleSequence"] = 105.into();
    let (code, out) = run(&["clear"], &v["input"].to_string());
    assert_eq!(code, 1);
    let got: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert!(got["error"].as_str().unwrap().contains("105"));
    assert_eq!(got.as_object().unwrap().len(), 1);

    let (code, out) = run(&["clear"], "{not json");
    assert_eq!(code, 1);
    let got: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert!(got["error"].is_string());

    let mut v = read("vectors/01-empty-book.json");
    v["input"]["extra"] = 1.into();
    let (code, _) = run(&["clear"], &v["input"].to_string());
    assert_eq!(code, 1);
}

#[test]
fn order_digest_matches_vector_with_and_without_unsigned_fields() {
    let v = read("digest-vectors.json");
    let t = &v["orders"][0];
    let expected = format!("{}\n", t["digestHex"].as_str().unwrap());
    let (code, out) = run(&["order-digest"], &t["order"].to_string());
    assert_eq!((code, out.as_str()), (0, expected.as_str()));

    let mut bare = t["order"].clone();
    let obj = bare.as_object_mut().unwrap();
    obj.remove("seq");
    obj.remove("receivedAtMs");
    obj.remove("signature");
    let (code, out) = run(&["order-digest"], &bare.to_string());
    assert_eq!((code, out.as_str()), (0, expected.as_str()));
}

#[test]
fn unknown_command_and_missing_command_fail() {
    let (code, out) = run(&["frobnicate"], "");
    assert_eq!(code, 1);
    assert!(out.contains("\"error\""));
    let (code, out) = run(&[], "");
    assert_eq!(code, 1);
    assert!(out.contains("usage"));
}
