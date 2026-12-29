use std::process::Command;

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_rustpbx-testkit")
}

#[test]
fn strict_gate_blocks_without_stable_observations_and_passes_with_manifest() {
    let output = Command::new(binary())
        .args(["gate", "--json"])
        .output()
        .expect("run testkit gate");
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("gate json");
    assert_eq!(value["release_ready"], false);

    let local = Command::new(binary())
        .args(["gate", "--allow-unverified"])
        .output()
        .expect("run local gate");
    assert!(local.status.success(), "{}", String::from_utf8_lossy(&local.stdout));

    let manifest_path = std::env::temp_dir().join(format!(
        "rustpbx-testkit-manifest-{}.json",
        std::process::id()
    ));
    std::fs::write(
        &manifest_path,
        r#"{
          "cases": {
            "sipp-digest-register": {
              "register_success": true,
              "invite_bye": true,
              "rtp_sent": 0,
              "rtp_received": 0
            },
            "sipp-rtp-g711u": {
              "register_success": true,
              "invite_bye": true,
              "rtp_sent": 250,
              "rtp_received": 250
            }
          }
        }"#,
    )
    .expect("write manifest");
    let output = Command::new(binary())
        .args([
            "gate",
            "--manifest",
            manifest_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("run strict gate with manifest");
    let _ = std::fs::remove_file(&manifest_path);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("manifest gate json");
    assert_eq!(value["release_ready"], true);
}

#[test]
fn vectors_and_maturity_commands_produce_reports() {
    let vectors = Command::new(binary())
        .args(["vectors", "--json"])
        .output()
        .expect("run vectors");
    assert!(vectors.status.success());
    let parsed: serde_json::Value = serde_json::from_slice(&vectors.stdout).unwrap();
    let results = parsed.as_array().unwrap();
    assert!(results.len() >= 6);
    assert!(results.iter().all(|result| result["passed"] == true));

    let maturity = Command::new(binary())
        .args(["maturity", "--json"])
        .output()
        .expect("run maturity");
    assert!(maturity.status.success());
    let rows: serde_json::Value = serde_json::from_slice(&maturity.stdout).unwrap();
    assert!(rows.as_array().unwrap().len() >= 7);
}
