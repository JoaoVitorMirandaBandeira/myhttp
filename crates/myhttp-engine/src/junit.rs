//! Relatório JUnit XML: uma suíte por iteração e um caso por etapa.

use myhttp_runner::{Report, StepReport, StepStatus};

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
            match outcome(step) {
                Some(outcome) => {
                    xml.push_str(&format!(">\n      {outcome}\n    </testcase>\n"));
                }
                None => xml.push_str("/>\n"),
            }
        }
        xml.push_str("  </testsuite>\n");
    }
    xml.push_str("</testsuites>\n");
    xml
}

/// Falha de preparo ou de envio é `error`; asserção ou extração não atendida é `failure`.
fn outcome(step: &StepReport) -> Option<String> {
    match step.status {
        StepStatus::Sent => None,
        StepStatus::NotExecuted => Some("<skipped/>".into()),
        StepStatus::Failed => Some(match &step.error {
            Some(error) => format!("<error message=\"{}\"/>", escape(error)),
            None => {
                let messages: Vec<&str> = step
                    .assertions
                    .iter()
                    .chain(&step.extractions)
                    .filter(|check| !check.passed)
                    .map(|check| check.message.as_str())
                    .collect();
                format!("<failure message=\"{}\"/>", escape(&messages.join("\n")))
            }
        }),
    }
}

fn totals<'a>(steps: impl Iterator<Item = &'a StepReport>) -> String {
    let (mut tests, mut failures, mut errors, mut skipped, mut time) = (0, 0, 0, 0, 0u64);
    for step in steps {
        tests += 1;
        time = time.saturating_add(step.latency_ms.unwrap_or(0));
        match step.status {
            StepStatus::Sent => {}
            StepStatus::NotExecuted => skipped += 1,
            StepStatus::Failed if step.error.is_some() => errors += 1,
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
    use myhttp_runner::{CheckReport, IterationReport};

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
        }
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
