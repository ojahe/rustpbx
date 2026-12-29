use rustpbx_testkit::{
    CaseEvaluation, CaseStatus, InteropManifest, ProtocolVectorResult, ReleaseGate,
    evaluate_manifest, protocol_vectors, run_protocol_vectors, validate_manifest,
};
use serde::Serialize;
use std::process::ExitCode;

#[derive(Debug, Default)]
struct Options {
    json: bool,
    manifest: Option<String>,
    allow_unverified: bool,
}

#[derive(Debug, Serialize)]
struct GateOutput {
    release_ready: bool,
    allow_unverified: bool,
    manifest: Option<String>,
    protocol_vectors: Vec<ProtocolVectorResult>,
    cases: Vec<CaseEvaluation>,
}

fn usage() -> &'static str {
    "rustpbx-testkit - executable SIP release gate for RustPBX\n\
     \n\
     USAGE:\n\
       rustpbx-testkit list [--json]\n\
       rustpbx-testkit vectors [--json]\n\
       rustpbx-testkit gate [--manifest <observations.json>] [--allow-unverified] [--json]\n\
       rustpbx-testkit maturity [--manifest <observations.json>] [--json]\n\
     \n\
     gate exit code is 0 only when every protocol vector passes, every stable interop\n\
     case has a passing observation, and every observed case passes. Without --manifest\n\
     stable interop cases are unverified and the gate fails unless --allow-unverified\n\
     is passed (useful for local protocol-only checks)."
}

fn parse_options(args: &[String]) -> Result<(String, Options), String> {
    let mut command: Option<String> = None;
    let mut options = Options::default();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--json" => options.json = true,
            "--allow-unverified" => options.allow_unverified = true,
            "--manifest" => {
                let value = iter.next().ok_or("--manifest needs a path")?;
                options.manifest = Some(value.clone());
            }
            "--help" | "-h" => return Ok(("help".to_string(), options)),
            _ => {
                if let Some(value) = arg.strip_prefix("--manifest=") {
                    options.manifest = Some(value.to_string());
                } else if arg.starts_with('-') {
                    return Err(format!("unknown option: {arg}"));
                } else if command.is_none() {
                    command = Some(arg.clone());
                } else {
                    return Err(format!("unexpected argument: {arg}"));
                }
            }
        }
    }
    Ok((command.unwrap_or_else(|| "help".to_string()), options))
}

fn load_manifest(
    gate: &ReleaseGate,
    path: Option<&str>,
) -> Result<InteropManifest, String> {
    let Some(path) = path else {
        return Ok(InteropManifest::default());
    };
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read manifest {path}: {error}"))?;
    let manifest = InteropManifest::parse(&text)
        .map_err(|error| format!("invalid manifest {path}: {error}"))?;
    if let Err(unknown) = validate_manifest(gate, &manifest) {
        return Err(format!(
            "manifest {path} has unknown case ids: {}",
            unknown.join(", ")
        ));
    }
    Ok(manifest)
}

fn print_json<T: Serialize>(value: &T) -> Result<(), String> {
    println!(
        "{}",
        serde_json::to_string_pretty(value).map_err(|error| error.to_string())?
    );
    Ok(())
}

fn cmd_list(options: &Options) -> Result<bool, String> {
    let gate = ReleaseGate::with_default_cases();
    if options.json {
        #[derive(Serialize)]
        struct ListOutput<'a> {
            cases: &'a [rustpbx_testkit::InteropCase],
            protocol_vectors: Vec<VectorSummary>,
        }
        #[derive(Serialize)]
        struct VectorSummary {
            id: &'static str,
            rfc_section: &'static str,
            description: &'static str,
        }
        let protocol_vectors = protocol_vectors()
            .iter()
            .map(|vector| VectorSummary {
                id: vector.id,
                rfc_section: vector.rfc_section,
                description: vector.description,
            })
            .collect();
        print_json(&ListOutput {
            cases: gate.cases(),
            protocol_vectors,
        })?;
    } else {
        println!("interop cases:");
        for case in gate.cases() {
            println!(
                "  {:<24} {:<8} {:<14} {}",
                case.id, case.maturity, case.peer, case.scenario
            );
        }
        println!("protocol vectors:");
        for vector in protocol_vectors() {
            println!(
                "  {:<40} {:<16} {}",
                vector.id, vector.rfc_section, vector.description
            );
        }
    }
    Ok(true)
}

fn cmd_vectors(options: &Options) -> Result<bool, String> {
    let results = run_protocol_vectors();
    let passed = results.iter().filter(|result| result.passed).count();
    if options.json {
        print_json(&results)?;
    } else {
        for result in &results {
            println!(
                "{} {} ({}){}",
                if result.passed { "PASS" } else { "FAIL" },
                result.id,
                result.rfc_section,
                if result.details.is_empty() {
                    String::new()
                } else {
                    format!(": {}", result.details.join("; "))
                }
            );
        }
        println!("protocol vectors: {passed}/{} passed", results.len());
    }
    Ok(passed == results.len())
}

fn cmd_gate(options: &Options) -> Result<bool, String> {
    let gate = ReleaseGate::with_default_cases();
    let manifest = load_manifest(&gate, options.manifest.as_deref())?;
    let vectors = run_protocol_vectors();
    let cases = evaluate_manifest(&gate, &manifest);
    let ready = gate.strict_ready(&manifest, &vectors, options.allow_unverified);
    if options.json {
        print_json(&GateOutput {
            release_ready: ready,
            allow_unverified: options.allow_unverified,
            manifest: options.manifest.clone(),
            protocol_vectors: vectors,
            cases,
        })?;
    } else {
        let vectors_passed = vectors.iter().filter(|result| result.passed).count();
        println!("protocol vectors: {vectors_passed}/{} passed", vectors.len());
        for result in vectors.iter().filter(|result| !result.passed) {
            println!("  FAIL {}: {}", result.id, result.details.join("; "));
        }
        println!("interop cases:");
        for case in &cases {
            let label = match case.status {
                CaseStatus::Passed => "PASS",
                CaseStatus::Failed => "FAIL",
                CaseStatus::Skipped => "SKIP",
            };
            println!(
                "  {label} {:<24} {:<8} {}{}",
                case.case_id,
                case.maturity,
                case.peer,
                if case.details.is_empty() {
                    String::new()
                } else {
                    format!(": {}", case.details.join("; "))
                }
            );
        }
        if options.allow_unverified && cases.iter().any(|case| case.status == CaseStatus::Skipped && case.maturity == rustpbx_testkit::Maturity::Stable) {
            println!("note: --allow-unverified set; missing stable interop observations do not block");
        }
        println!(
            "release gate: {}",
            if ready { "PASS" } else { "BLOCKED" }
        );
    }
    Ok(ready)
}

fn cmd_maturity(options: &Options) -> Result<bool, String> {
    let gate = ReleaseGate::with_default_cases();
    let manifest = load_manifest(&gate, options.manifest.as_deref())?;
    let cases = evaluate_manifest(&gate, &manifest);
    #[derive(Serialize)]
    struct MaturityRow {
        case_id: String,
        declared_maturity: rustpbx_testkit::Maturity,
        verification: CaseStatus,
        evidence: Vec<String>,
    }
    let rows: Vec<MaturityRow> = cases
        .into_iter()
        .map(|case| MaturityRow {
            case_id: case.case_id,
            declared_maturity: case.maturity,
            verification: case.status,
            evidence: case.details,
        })
        .collect();
    if options.json {
        print_json(&rows)?;
    } else {
        for row in &rows {
            println!(
                "{:<24} declared={:<8} verification={:?}{}",
                row.case_id,
                row.declared_maturity,
                row.verification,
                if row.evidence.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", row.evidence.join("; "))
                }
            );
        }
    }
    // Maturity report is informational; callers that need gating use `gate`.
    Ok(true)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (command, options) = match parse_options(&args) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("error: {error}\n\n{}", usage());
            return ExitCode::from(2);
        }
    };
    let result = match command.as_str() {
        "help" => {
            println!("{}", usage());
            Ok(true)
        }
        "list" => cmd_list(&options),
        "vectors" => cmd_vectors(&options),
        "gate" => cmd_gate(&options),
        "maturity" => cmd_maturity(&options),
        other => Err(format!("unknown command: {other}")),
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(2)
        }
    }
}
