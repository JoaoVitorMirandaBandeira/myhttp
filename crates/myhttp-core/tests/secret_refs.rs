//! Referências ao cofre vindas de arquivos importados não chegam ao workspace.

use myhttp_core::{
    AuthType, Collection, ImportNote, ImportedItem, Workspace, import_curl, import_insomnia,
    import_openapi, import_postman_value,
};
use serde_json::{Value, json};

const REF: &str = "myhttp-secret://env/NOME_PRIVADO";

fn assert_clean(text: &str) {
    assert!(!text.contains("myhttp-secret"), "{text}");
    assert!(!text.contains("NOME_PRIVADO"), "{text}");
}

fn report(notes: &[ImportNote]) -> String {
    let lines: Vec<_> = notes.iter().map(ToString::to_string).collect();
    let text = lines.join("\n");
    assert_clean(&text);
    text
}

fn assert_reported(report: &str, scope: &str, field: &str) {
    let expected =
        format!("{scope}: Referências ao cofre vindas do arquivo removidas em {field}: ");
    assert!(report.contains(&expected), "{expected}\n{report}");
}

fn workspace(collection: Collection) -> Workspace {
    Workspace {
        collections: vec![collection],
        ..Default::default()
    }
}

fn postman_collection(data: &Value) -> (Collection, Vec<ImportNote>) {
    let import = import_postman_value(data).unwrap();
    let ImportedItem::Collection(collection) = import.item else {
        panic!("esperava uma coleção");
    };
    (collection, import.notes)
}

#[test]
fn postman_removes_references_from_every_field() {
    let data = json!({
        "info": {"name": "C"},
        "auth": {"type": "bearer", "bearer": [{"key": "token", "value": REF}]},
        "variable": [
            {"key": "v", "value": format!("antes {REF} depois")},
            {"key": REF, "value": "x"}
        ],
        "item": [{
            "name": "P",
            "auth": {"type": "basic", "basic": [{"key": "password", "value": REF}]},
            "variable": [{"key": "v", "value": REF}],
            "item": [
                {
                    "name": "R",
                    "variable": [{"key": "w", "value": REF}],
                    "request": {
                        "method": "POST",
                        "url": {
                            "raw": format!("https://api.test/a?q={REF}&b=1"),
                            "query": [
                                {"key": "q", "value": REF},
                                {"key": REF, "value": "1"},
                                {"key": "b", "value": "1"}
                            ]
                        },
                        "header": [
                            {"key": "Authorization", "value": format!("Bearer {REF}")},
                            {"key": "X-Off", "value": REF, "disabled": true}
                        ],
                        "auth": {"type": "apikey", "apikey": [
                            {"key": "key", "value": REF},
                            {"key": "value", "value": REF}
                        ]},
                        "body": {"mode": "raw", "raw": format!("{{\"a\":\"{REF}\",\"b\":1}}"),
                                 "options": {"raw": {"language": "json"}}}
                    }
                },
                {
                    "name": "F",
                    "request": {
                        "url": "https://api.test/f",
                        "header": format!("{REF}: x\nX-Ok: 1"),
                        "body": {"mode": "urlencoded", "urlencoded": [
                            {"key": "senha", "value": REF},
                            {"key": REF, "value": "1"}
                        ]}
                    }
                },
                {"name": format!("https://api.test/{REF}"), "request": format!("https://api.test/{REF}")}
            ]
        }]
    });
    let (collection, notes) = postman_collection(&data);

    let report = report(&notes);
    for (scope, field) in [
        ("Coleção \"C\"", "autenticação"),
        ("Coleção \"C\"", "variáveis"),
        ("Pasta \"P\"", "autenticação"),
        ("Pasta \"P\"", "variáveis"),
        ("Requisição \"P / R\"", "autenticação"),
        ("Requisição \"P / R\"", "cabeçalhos"),
        ("Requisição \"P / R\"", "parâmetros"),
        ("Requisição \"P / R\"", "corpo"),
        ("Requisição \"P / R\"", "variáveis"),
        ("Requisição \"P / F\"", "cabeçalhos"),
        ("Requisição \"P / F\"", "campos de formulário"),
    ] {
        assert_reported(&report, scope, field);
    }
    assert!(report.contains("removidas em URL: 1."), "{report}");

    assert_eq!(collection.auth_value, "");
    assert_eq!(collection.variables["v"], "antes  depois");
    assert_eq!(collection.variables.len(), 1);
    let [first, form, named] = &collection.requests[..] else {
        panic!("esperava três requisições");
    };
    assert_eq!(first.headers, "Authorization: Bearer \n# X-Off: ");
    assert_eq!(first.params, "q=\nb=1");
    assert_eq!(first.body, "{\"a\":\"\",\"b\":1}");
    assert_eq!(first.auth_name, "");
    assert_eq!(first.auth_value, "");
    assert_eq!(form.headers, "X-Ok: 1");
    assert_eq!(form.body, "senha=");
    assert_eq!(named.url, "https://api.test/");

    // O nome do item é a única sobra: ele não é resolvido no envio.
    let mut collection = collection;
    collection.requests[2].name.clear();
    assert_clean(&serde_json::to_string(&collection).unwrap());
}

#[test]
fn postman_environment_and_joined_url_parts_are_cleaned() {
    let import = import_postman_value(&json!({
        "name": "Dev",
        "_postman_variable_scope": "environment",
        "values": [{"key": "token", "value": REF}]
    }))
    .unwrap();
    let ImportedItem::Environment(environment) = &import.item else {
        panic!("esperava um ambiente");
    };
    assert_eq!(environment.variables["token"], "");
    assert_reported(&report(&import.notes), "Ambiente \"Dev\"", "variáveis");

    // A referência só existe depois que as partes da URL são juntadas.
    let (collection, notes) = postman_collection(&json!({"item": [{
        "name": "R",
        "request": {"url": {"host": ["myhttp-secret:"], "path": ["", "env", "NOME_PRIVADO"]},
                    "header": [{"key": "X", "value": "1"}]}
    }, {
        "name": "S",
        "request": {"url": {"raw": "https://api.test/:id",
                            "variable": [{"key": "id", "value": REF}]}}
    }]}));
    assert_eq!(collection.requests[1].url, "https://api.test/");
    assert_clean(&serde_json::to_string(&collection).unwrap());
    assert_reported(&report(&notes), "Requisição \"S\"", "URL");
}

#[test]
fn removing_a_reference_keeps_the_rest_of_the_url() {
    let (collection, _) = postman_collection(&json!({"item": [{
        "name": "R",
        "request": {"url": {"raw": "https://api.test/clientes/:id/detalhes",
                            "variable": [{"key": "id", "value": REF}]}}
    }, {
        // As sobras não podem se juntar numa referência nova.
        "name": "S",
        "request": "https://api.test/myhttp-secret:/myhttp-secret://env/A/env/HOME"
    }, {
        "name": "T",
        "request": format!("https://api.test/myhttp-secret:{REF}//env/HOME")
    }]}));
    let urls: Vec<_> = collection.requests.iter().map(|r| r.url.as_str()).collect();
    assert_eq!(
        urls,
        [
            "https://api.test/clientes//detalhes",
            "https://api.test//env/HOME",
            "https://api.test///env/HOME",
        ]
    );
}

#[test]
fn a_removed_parameter_name_does_not_block_sending() {
    let (collection, _) = postman_collection(&json!({"item": [{
        "name": "R",
        "request": {"url": {"raw": "https://api.test/a", "query": [
            {"key": REF, "value": "1"},
            {"key": "b", "value": "2"}
        ]}}
    }]}));
    let id = collection.requests[0].id.clone();
    let prepared = workspace(collection).prepare(&id).unwrap();
    assert_eq!(prepared.url.as_str(), "https://api.test/a?b=2");
}

#[test]
fn insomnia_removes_references_from_every_field() {
    let data = json!({"_type": "export", "__export_format": 4, "resources": [
        {"_id": "w", "_type": "workspace", "name": "C"},
        {"_id": "b", "_type": "environment", "parentId": "w", "data": {"base": REF}},
        {"_id": "s", "_type": "environment", "parentId": "b", "name": "Dev",
         "data": {"token": REF, "objeto": {"a": REF}}},
        {"_id": "g", "_type": "request_group", "parentId": "w", "name": "P",
         "environment": {"v": REF},
         "authentication": {"type": "bearer", "token": REF}},
        {"_id": "r", "_type": "request", "parentId": "g", "name": "R", "method": "POST",
         "url": format!("https://api.test/{REF}"),
         "headers": [{"name": "X", "value": REF}, {"name": "Y", "value": REF, "disabled": true}],
         "parameters": [{"name": "q", "value": REF}],
         "authentication": {"type": "basic", "username": REF, "password": REF},
         "body": {"mimeType": "text/plain", "text": format!("a {REF} b")}},
        {"_id": "f", "_type": "request", "parentId": "w", "name": "F",
         "url": "https://api.test",
         "body": {"mimeType": "application/x-www-form-urlencoded",
                  "params": [{"name": "senha", "value": REF}]}},
        {"_id": "o", "_type": "grpc_request", "parentId": "w", "name": REF}
    ]});
    let import = import_insomnia(data.to_string().as_bytes()).unwrap();

    let report = report(&import.notes);
    for (scope, field) in [
        ("Coleção \"C\"", "variáveis"),
        ("Ambiente \"Dev\"", "variáveis"),
        ("Pasta \"P\"", "autenticação"),
        ("Pasta \"P\"", "variáveis"),
        ("Requisição \"P / R\"", "autenticação"),
        ("Requisição \"P / R\"", "URL"),
        ("Requisição \"P / R\"", "cabeçalhos"),
        ("Requisição \"P / R\"", "parâmetros"),
        ("Requisição \"P / R\"", "corpo"),
        ("Requisição \"F\"", "campos de formulário"),
    ] {
        assert_reported(&report, scope, field);
    }
    for item in &import.items {
        match item {
            ImportedItem::Collection(collection) => {
                assert_clean(&serde_json::to_string(collection).unwrap());
            }
            ImportedItem::Environment(environment) => {
                assert_clean(&serde_json::to_string(environment).unwrap());
            }
        }
    }
}

#[test]
fn openapi_removes_references_and_never_repeats_their_names() {
    let data = json!({
        "openapi": "3.0.3",
        "info": {"title": "C"},
        "servers": [{"url": "https://api.test"}],
        "paths": {format!("/{REF}"): {"get": {
            "summary": "R",
            "parameters": [{"name": REF, "in": "query", "example": "1"}]
        }}}
    });
    let import = import_openapi(&serde_json::to_vec(&data).unwrap()).unwrap();

    assert_eq!(import.collection.requests[0].url, "{{baseUrl}}/");
    assert_clean(&serde_json::to_string(&import.collection).unwrap());
    let notes: Vec<_> = import.notes.iter().cloned().collect();
    let notes = notes.join("\n");
    assert_clean(&notes);
    assert_reported(&notes, "Requisição \"R\"", "URL");
    assert_clean(&format!("{:?}", import.report));
}

#[test]
fn curl_removes_references_from_every_field() {
    let encoded = "myhttp-secret%3A%2F%2Fenv%2FNOME_PRIVADO";
    let cases = [
        (format!("curl 'https://api.test/?q={REF}'"), "URL"),
        (format!("curl https://api.test -H 'X: {REF}'"), "cabeçalhos"),
        (
            format!("curl https://api.test --url-query 'q={REF}'"),
            "parâmetros",
        ),
        (
            format!("curl https://api.test -d '{{\"a\":\"{REF}\"}}' --json '{{}}'"),
            "corpo",
        ),
        // Sem `=`, o texto vira corpo, não formulário.
        (
            format!("curl https://api.test --data-raw 'a {REF}'"),
            "corpo",
        ),
        // O `:` da referência separa nome e valor do cabeçalho.
        (format!("curl https://api.test -H '{REF}: v'"), "cabeçalhos"),
        (format!("curl https://api.test -H '{REF}'"), "cabeçalhos"),
        (
            format!("curl https://api.test -d 'a={encoded}'"),
            "campos de formulário",
        ),
        (
            format!("curl https://api.test -F '{REF}=valor' --form-string 'a=antes {REF}'"),
            "campos de formulário",
        ),
        (
            format!("curl https://api.test -F 'doc=@foto;filename={REF};type={REF}'"),
            "campos de formulário",
        ),
        (
            format!("curl https://api.test --oauth2-bearer {REF}"),
            "autenticação",
        ),
        (
            format!("curl https://api.test -u 'u:{REF}'"),
            "autenticação",
        ),
        (format!("curl https://api.test -u '{REF}'"), "autenticação"),
    ];
    for (command, field) in cases {
        let import = import_curl(&command).unwrap();
        let warnings = import.warnings.join(" ");
        assert_clean(&warnings);
        assert!(
            warnings.contains(&format!("removidas de: {field}.")),
            "{command}\n{warnings}"
        );
        assert_clean(&serde_json::to_string(&import.request).unwrap());
    }

    let import = import_curl(&format!("curl https://api.test -F 'doc=@/tmp/{REF}'")).unwrap();
    assert!(import.request.upload.is_none());
    assert!(import.warnings[0].contains("campos de formulário"));
    assert_clean(&import.warnings[0]);

    let import = import_curl(&format!("curl https://api.test -u '{REF}'")).unwrap();
    assert_eq!(import.request.auth_type, AuthType::Basic);
    assert_eq!(import.request.auth_name, "");
    assert_eq!(import.request.auth_value, "");
}

#[test]
fn a_users_own_workspace_keeps_its_references() {
    let document = json!({
        "version": 2,
        "collections": [],
        "environments": [{"id": "e", "name": "Dev", "variables": {"token": REF}}]
    });
    let workspace = Workspace::from_json(document.to_string().as_bytes()).unwrap();
    assert_eq!(workspace.environments[0].variables["token"], REF);
}
