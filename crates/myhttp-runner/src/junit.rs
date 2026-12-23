//! Relatório JUnit XML: uma suíte por iteração e um caso por etapa.

use crate::{Report, StepReport, StepStatus};

/// Relatório JUnit XML. Usa os textos já mascarados do [`Report`].
pub fn to_junit(report: &Report) -> String {
    let steps = report
        .iterations
        .iter()
        .flat_map(|iteration| &iteration.steps);
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites {}>\n",
        totals(steps)
    );
    for iteration in &report.iterations {
        xml.push_str(&format!(
            "  <testsuite name=\"iteração {}\" {}>\n",
            iteration.number,
            totals(iteration.steps.iter())
        ));
        for (index, step) in iteration.steps.iter().enumerate() {
            xml.push_str(&format!(
                "    <testcase name=\"{}. {}\" classname=\"{}\" time=\"{}\"",
                index + 1,
                escape(&step.name),
                escape(&step.request_id),
                seconds(step.latency_ms.unwrap_or(0))
            ));
            let mut body = String::new();
            if let Some(outcome) = outcome(step) {
                body.push_str(&format!("\n      {outcome}"));
            }
            let tests = script_tests(step);
            if !tests.is_empty() {
                body.push_str(&format!(
                    "\n      <system-out>{}</system-out>",
                    escape(&tests.join("\n"))
                ));
            }
            if body.is_empty() {
                xml.push_str("/>\n");
            } else {
                xml.push_str(&format!(">{body}\n    </testcase>\n"));
            }
        }
        xml.push_str("  </testsuite>\n");
    }
    xml.push_str("</testsuites>\n");
    xml
}

/// Falha de preparo, de envio ou de script antes do envio é `error`; asserção, extração, teste ou
/// script depois do envio não atendido é `failure`.
fn outcome(step: &StepReport) -> Option<String> {
    match step.status {
        StepStatus::Sent => None,
        StepStatus::NotExecuted => Some("<skipped/>".into()),
        StepStatus::Failed => {
            let message = escape(&step.failure_messages().join("\n"));
            Some(if step.is_error() {
                format!("<error message=\"{message}\"/>")
            } else {
                format!("<failure message=\"{message}\"/>")
            })
        }
    }
}

/// Testes dos scripts da etapa, com o resultado. Vão para `system-out`, para que os que passaram
/// também apareçam no relatório.
fn script_tests(step: &StepReport) -> Vec<String> {
    [&step.script_before, &step.script_after]
        .into_iter()
        .flatten()
        .flat_map(|script| &script.tests)
        .map(|test| {
            let result = if test.passed { "passou" } else { "não passou" };
            format!("{}: {result}", test.name)
        })
        .collect()
}

fn totals<'a>(steps: impl Iterator<Item = &'a StepReport>) -> String {
    let (mut tests, mut failures, mut errors, mut skipped, mut time) = (0, 0, 0, 0, 0u64);
    for step in steps {
        tests += 1;
        time = time.saturating_add(step.latency_ms.unwrap_or(0));
        match step.status {
            StepStatus::Sent => {}
            StepStatus::NotExecuted => skipped += 1,
            StepStatus::Failed if step.is_error() => errors += 1,
            StepStatus::Failed => failures += 1,
        }
    }
    format!(
        "tests=\"{tests}\" failures=\"{failures}\" errors=\"{errors}\" skipped=\"{skipped}\" time=\"{}\"",
        seconds(time)
    )
}

fn seconds(milliseconds: u64) -> String {
    format!("{}.{:03}", milliseconds / 1000, milliseconds % 1000)
}

/// Escapa um valor de atributo. O que o XML 1.0 proíbe, mesmo como referência, vira U+FFFD.
fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            // Como referência, sobrevivem à normalização de atributos.
            '\t' => escaped.push_str("&#9;"),
            '\n' => escaped.push_str("&#10;"),
            '\r' => escaped.push_str("&#13;"),
            '\0'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => escaped.push('\u{fffd}'),
            other => escaped.push(other),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use crate::{CheckReport, IterationReport, ScriptReport, TestReport};

    use super::*;

    fn step(name: &str, status: StepStatus, error: Option<&str>) -> StepReport {
        StepReport {
            request_id: "a&b".into(),
            name: name.into(),
            status,
            http_status: None,
            latency_ms: (status == StepStatus::Sent).then_some(1234),
            error: error.map(str::to_owned),
            assertions: Vec::new(),
            extractions: Vec::new(),
            script_before: None,
            script_after: None,
        }
    }

    fn script(error: Option<&str>, tests: &[(&str, bool)]) -> ScriptReport {
        ScriptReport {
            error: error.map(str::to_owned),
            tests: tests
                .iter()
                .map(|(name, passed)| TestReport {
                    name: (*name).into(),
                    passed: *passed,
                })
                .collect(),
            tests_truncated: false,
            logs: Vec::new(),
            logs_truncated: false,
        }
    }

    #[test]
    fn script_errors_and_tests_have_their_own_classes() {
        let mut before = step("antes", StepStatus::Failed, None);
        before.script_before = Some(script(Some("Linha 1: erro"), &[]));
        let mut after = step("depois", StepStatus::Failed, None);
        after.script_after = Some(script(None, &[("passa", true), ("falha & cia", false)]));
        let mut passed = step("ok", StepStatus::Sent, None);
        passed.script_after = Some(script(None, &[("passa", true)]));
        let report = Report {
            cancelled: false,
            iterations: vec![IterationReport {
                number: 1,
                steps: vec![before, after, passed],
            }],
        };
        let xml = to_junit(&report);
        assert!(
            xml.contains("tests=\"3\" failures=\"1\" errors=\"1\""),
            "{xml}"
        );
        assert!(xml.contains("<error message=\"Linha 1: erro\"/>"), "{xml}");
        assert!(
            xml.contains("<failure message=\"teste não atendido: falha &amp; cia\"/>"),
            "{xml}"
        );
        assert!(
            xml.contains("<system-out>passa: passou&#10;falha &amp; cia: não passou</system-out>"),
            "{xml}"
        );
        assert!(
            xml.contains("<system-out>passa: passou</system-out>"),
            "{xml}"
        );
    }

    #[test]
    fn escapes_text_and_counts_each_outcome() {
        let mut failed = step("três", StepStatus::Failed, None);
        for (passed, message) in [(false, "um\ndois"), (true, "ok"), (false, "\t\r")] {
            failed.assertions.push(CheckReport {
                passed,
                message: message.into(),
            });
        }
        let report = Report {
            cancelled: false,
            iterations: vec![IterationReport {
                number: 1,
                steps: vec![
                    step("<\"um\"> & 'x'", StepStatus::Sent, None),
                    step(
                        "dois",
                        StepStatus::Failed,
                        Some("\0\u{1b}\u{fffe}\u{ffff}é"),
                    ),
                    failed,
                    step("quatro", StepStatus::NotExecuted, None),
                ],
            }],
        };
        let totals = "tests=\"4\" failures=\"1\" errors=\"1\" skipped=\"1\" time=\"1.234\"";
        let expected = [
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>".to_owned(),
            format!("<testsuites {totals}>"),
            format!("  <testsuite name=\"iteração 1\" {totals}>"),
            "    <testcase name=\"1. &lt;&quot;um&quot;&gt; &amp; &apos;x&apos;\" classname=\"a&amp;b\" time=\"1.234\"/>".to_owned(),
            "    <testcase name=\"2. dois\" classname=\"a&amp;b\" time=\"0.000\">".to_owned(),
            "      <error message=\"\u{fffd}\u{fffd}\u{fffd}\u{fffd}é\"/>".to_owned(),
            "    </testcase>".to_owned(),
            "    <testcase name=\"3. três\" classname=\"a&amp;b\" time=\"0.000\">".to_owned(),
            "      <failure message=\"um&#10;dois&#10;&#9;&#13;\"/>".to_owned(),
            "    </testcase>".to_owned(),
            "    <testcase name=\"4. quatro\" classname=\"a&amp;b\" time=\"0.000\">".to_owned(),
            "      <skipped/>".to_owned(),
            "    </testcase>".to_owned(),
            "  </testsuite>".to_owned(),
            "</testsuites>".to_owned(),
        ]
        .join("\n")
            + "\n";
        assert_eq!(to_junit(&report), expected);
    }
}
