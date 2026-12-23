//! Resultado dos scripts na resposta: o rótulo da aba Scripts, a lista de testes, logs e avisos,
//! e a mensagem que aparece no lugar da resposta quando o envio não chega a ela.

use gpui_kit::{prelude::*, *};
use myhttp_script::Limits;

use crate::{
    response_select::{selectable, text_id},
    store::{ScriptFailure, ScriptReport, ScriptRun},
    theme::*,
};

/// A falha com a linha, quando o motor a sabe.
pub fn failure_text(failure: &ScriptFailure) -> String {
    match failure.line {
        Some(line) => format!("Linha {line}: {}", failure.message),
        None => failure.message.clone(),
    }
}

/// O rótulo da aba Scripts: `None` se nenhum script rodou. Senão, o sufixo com os testes que
/// passaram, somados nos dois scripts, e o aviso de erro com texto, junto com se houve erro.
pub fn scripts_label(run: &ScriptRun) -> Option<(String, bool)> {
    let reports: Vec<&ScriptReport> = [run.before.as_ref(), run.after.as_ref()]
        .into_iter()
        .flatten()
        .collect();
    if reports.is_empty() {
        return None;
    }
    let total: usize = reports.iter().map(|report| report.tests.len()).sum();
    let passed: usize = reports.iter().map(|report| report.passed()).sum();
    let failed = reports.iter().any(|report| report.failure.is_some());
    let mut parts = Vec::new();
    if total > 0 {
        parts.push(format!("{passed}/{total}"));
    }
    if failed {
        parts.push("erro".to_owned());
    }
    let suffix = if parts.is_empty() {
        String::new()
    } else {
        format!(" ({})", parts.join(" · "))
    };
    Some((suffix, failed))
}

/// Uma linha de texto que o mouse pode selecionar, como item da lista.
fn line(serial: u64, order: &mut usize, color: u32, text: String, mono: bool) -> Stateful<Div> {
    let index = *order;
    *order += 1;
    div()
        .id(text_id("script-linha", serial, index))
        .role(Role::ListItem)
        .aria_label(text.clone())
        .w_full()
        .min_w_0()
        .text_color(rgb(color))
        .when(mono, |row| row.font_family(MONO))
        .child(selectable("script-linha", serial, index, text))
}

/// Os registros de um script que rodou. A falha só aparece com `show_failure`: no lugar da
/// resposta, a mensagem do envio já a traz. Sem nada a mostrar fora dela, a seção some.
fn report_view(
    title: &'static str,
    report: &ScriptReport,
    serial: u64,
    show_failure: bool,
    order: &mut usize,
) -> Option<Div> {
    let shown_failure = report.failure.as_ref().filter(|_| show_failure);
    let has_records = !report.tests.is_empty()
        || !report.logs.is_empty()
        || !report.notes.is_empty()
        || report.tests_truncated
        || report.logs_truncated;
    if report.failure.is_some() && shown_failure.is_none() && !has_records {
        return None;
    }
    let limits = Limits::default();
    let mut block = div().flex().flex_col().gap_1().child(
        div()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(TEXT))
            .child(title),
    );
    if let Some(failure) = shown_failure {
        block = block.child(line(
            serial,
            order,
            DANGER,
            format!("Erro: {}", failure_text(failure)),
            false,
        ));
    }
    for test in &report.tests {
        let (mark, color) = if test.passed {
            ("✓", SUCCESS)
        } else {
            ("✗", DANGER)
        };
        block = block.child(line(
            serial,
            order,
            color,
            format!("{mark} {}", test.name),
            false,
        ));
    }
    // Um registro cortado também liga o aviso: o texto diz o limite, que vale para os dois casos.
    if report.tests_truncated {
        block = block.child(line(
            serial,
            order,
            TEXT_MUTED,
            format!(
                "Testes cortados ou além do limite: até {} testes, de {} bytes cada.",
                limits.max_tests, limits.max_entry_bytes
            ),
            false,
        ));
    }
    for log in &report.logs {
        block = block.child(line(serial, order, TEXT_SECONDARY, log.clone(), true));
    }
    if report.logs_truncated {
        block = block.child(line(
            serial,
            order,
            TEXT_MUTED,
            format!(
                "Linhas de log cortadas ou além do limite: até {} linhas, de {} bytes cada.",
                limits.max_logs, limits.max_entry_bytes
            ),
            false,
        ));
    }
    for note in &report.notes {
        block = block.child(line(
            serial,
            order,
            TEXT_SECONDARY,
            format!("Aviso: {note}"),
            false,
        ));
    }
    if !has_records && shown_failure.is_none() {
        block = block.child(line(
            serial,
            order,
            TEXT_MUTED,
            "Rodou sem testes, registros nem avisos.".to_owned(),
            false,
        ));
    }
    Some(block)
}

/// A aba Scripts: o que cada script registrou, na ordem em que rodaram. A lista rola.
pub fn scripts_view(run: &ScriptRun, serial: u64, show_failures: bool) -> Stateful<Div> {
    let mut order = 0;
    let mut sections = div().flex().flex_col().gap_4();
    for (title, report) in [
        ("Antes de enviar", run.before.as_ref()),
        ("Depois da resposta", run.after.as_ref()),
    ] {
        if let Some(block) =
            report.and_then(|report| report_view(title, report, serial, show_failures, &mut order))
        {
            sections = sections.child(block);
        }
    }
    div()
        .id("script-results")
        .role(Role::List)
        .aria_label("Resultados dos scripts")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px_5()
        .py_3()
        .child(sections)
}

/// Um envio que parou com o script de antes já rodado: o título e a mensagem do envio saem no
/// lugar da resposta, com o que o script registrou embaixo. A falha do script não se repete,
/// porque a mensagem já a traz.
pub fn message_with_scripts(
    title: &'static str,
    title_color: u32,
    detail: String,
    report: &ScriptReport,
    serial: u64,
) -> Stateful<Div> {
    div()
        .id("response-message")
        .role(Role::Status)
        .aria_label(format!("{title}. {detail}"))
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .flex_none()
                .px_5()
                .pt_3()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(title_color))
                        .child(title),
                )
                .child(div().text_color(rgb(TEXT_MUTED)).child(detail)),
        )
        .child(scripts_view(
            &ScriptRun {
                before: Some(report.clone()),
                after: None,
            },
            serial,
            false,
        ))
}

#[cfg(test)]
mod tests {
    use super::{failure_text, report_view, scripts_label};
    use crate::store::{ScriptFailure, ScriptReport, ScriptRun, ScriptTest};

    fn test(name: &str, passed: bool) -> ScriptTest {
        ScriptTest {
            name: name.to_owned(),
            passed,
        }
    }

    fn report(tests: Vec<ScriptTest>, failure: bool) -> ScriptReport {
        ScriptReport {
            failure: failure.then(|| ScriptFailure {
                message: "x".to_owned(),
                line: Some(1),
            }),
            tests,
            ..ScriptReport::default()
        }
    }

    #[test]
    fn sem_script_nao_ha_aba() {
        assert_eq!(scripts_label(&ScriptRun::default()), None);
    }

    #[test]
    fn so_testes_mostram_quantos_passaram() {
        let run = ScriptRun {
            before: Some(report(
                vec![test("a", true), test("b", false), test("c", true)],
                false,
            )),
            after: None,
        };
        assert_eq!(scripts_label(&run), Some((" (2/3)".to_owned(), false)));
    }

    #[test]
    fn so_erro_aparece_com_texto() {
        let run = ScriptRun {
            before: None,
            after: Some(report(Vec::new(), true)),
        };
        assert_eq!(scripts_label(&run), Some((" (erro)".to_owned(), true)));
    }

    #[test]
    fn testes_e_erro_juntos() {
        let run = ScriptRun {
            before: Some(report(vec![test("a", true), test("b", true)], false)),
            after: Some(report(vec![test("c", false)], true)),
        };
        assert_eq!(
            scripts_label(&run),
            Some((" (2/3 · erro)".to_owned(), true))
        );
    }

    #[test]
    fn script_sem_testes_nem_erro_so_diz_que_rodou() {
        let run = ScriptRun {
            before: Some(ScriptReport::default()),
            after: None,
        };
        assert_eq!(scripts_label(&run), Some((String::new(), false)));
    }

    #[test]
    fn falha_mostra_a_linha_so_quando_o_motor_a_sabe() {
        let with_line = ScriptFailure {
            message: "x".to_owned(),
            line: Some(3),
        };
        assert_eq!(failure_text(&with_line), "Linha 3: x");
        let without_line = ScriptFailure {
            message: "x".to_owned(),
            line: None,
        };
        assert_eq!(failure_text(&without_line), "x");
    }

    #[test]
    fn falha_sem_registros_some_quando_nao_e_mostrada() {
        let failing = report(Vec::new(), true);
        let mut order = 0;
        // A mensagem do envio já traz a falha: sem registros, a seção não aparece.
        assert!(report_view("Antes de enviar", &failing, 1, false, &mut order).is_none());
        assert_eq!(order, 0);
        assert!(report_view("Antes de enviar", &failing, 1, true, &mut order).is_some());
        assert_eq!(order, 1);
    }

    #[test]
    fn falha_com_registros_fica_de_fora_quando_nao_e_mostrada() {
        let failing = report(vec![test("a", true)], true);
        let mut order = 0;
        assert!(report_view("Antes de enviar", &failing, 1, false, &mut order).is_some());
        // Só o teste entra na lista: a falha fica de fora.
        assert_eq!(order, 1);
        let mut order = 0;
        assert!(report_view("Antes de enviar", &failing, 1, true, &mut order).is_some());
        assert_eq!(order, 2);
    }
}
