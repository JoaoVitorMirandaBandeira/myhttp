//! Cookie jar isolado, compartilhável e desativável, apoiado em `cookie_store`.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use cookie_store::{CookieDomain, CookieExpiration, CookieStore, RawCookie};
use http::header::{COOKIE, SET_COOKIE};
use http::{HeaderMap, HeaderName, HeaderValue};
use url::Url;

use crate::error::TransportError;

/// Metadados de um cookie guardado. O valor só sai por [`CookieJar::value`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookieInfo {
    /// Domínio ao qual o cookie pertence, sem ponto inicial.
    pub domain: String,
    pub path: String,
    pub name: String,
    /// `None` para cookie de sessão.
    pub expires: Option<SystemTime>,
    /// `true` quando o cookie não vale para subdomínios.
    pub host_only: bool,
    pub secure: bool,
    pub http_only: bool,
}

/// Cookie jar de um workspace.
///
/// Clonar compartilha o mesmo conteúdo; jars criados separadamente são isolados.
#[derive(Clone)]
pub struct CookieJar {
    state: Arc<Mutex<JarState>>,
}

struct JarState {
    store: CookieStore,
    /// Sem a lista de sufixos públicos, todo cookie fica restrito ao host que o definiu.
    has_suffix_list: bool,
    enabled: bool,
}

impl CookieJar {
    /// Jar vazio e ativo, sem lista de sufixos públicos.
    ///
    /// Sem a lista não há como recusar `Domain=com.br`, então cookies não são compartilhados com
    /// subdomínios: `Domain` igual ao host vira cookie só do host, e qualquer outro é recusado.
    pub fn new() -> Self {
        Self::from_store(CookieStore::default(), false)
    }

    /// Jar que aceita `Domain` de domínios superiores, recusando os sufixos públicos de `list`.
    ///
    /// `list` é o texto de `public_suffix_list.dat` (<https://publicsuffix.org/list/>).
    pub fn with_public_suffix_list(list: &str) -> Result<Self, TransportError> {
        let list = list
            .parse()
            .map_err(|_| TransportError::invalid_request("Lista de sufixos públicos inválida."))?;
        Ok(Self::from_store(
            CookieStore::default().with_suffix_list(list),
            true,
        ))
    }

    fn from_store(store: CookieStore, has_suffix_list: bool) -> Self {
        Self {
            state: Arc::new(Mutex::new(JarState {
                store,
                has_suffix_list,
                enabled: true,
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, JarState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn is_enabled(&self) -> bool {
        self.lock().enabled
    }

    /// Desativado, o jar não envia nem guarda cookies, mas mantém o conteúdo.
    pub fn set_enabled(&self, enabled: bool) {
        self.lock().enabled = enabled;
    }

    /// Lista os cookies não expirados, ordenados por domínio, caminho e nome.
    pub fn list(&self) -> Vec<CookieInfo> {
        let state = self.lock();
        let mut cookies: Vec<CookieInfo> = state
            .store
            .iter_unexpired()
            .map(|cookie| CookieInfo {
                domain: String::from(&cookie.domain),
                path: String::from(&cookie.path),
                name: cookie.name().to_string(),
                expires: match cookie.expires {
                    CookieExpiration::AtUtc(at) => {
                        u64::try_from(at.unix_timestamp()).ok().and_then(|secs| {
                            SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(secs))
                        })
                    }
                    CookieExpiration::SessionEnd => None,
                },
                host_only: matches!(cookie.domain, CookieDomain::HostOnly(_)),
                secure: cookie.secure() == Some(true),
                http_only: cookie.http_only() == Some(true),
            })
            .collect();
        cookies.sort_by(|left, right| {
            (&left.domain, &left.path, &left.name).cmp(&(&right.domain, &right.path, &right.name))
        });
        cookies
    }

    /// Devolve o valor de um cookie não expirado, identificado como em [`CookieJar::list`].
    pub fn value(&self, domain: &str, path: &str, name: &str) -> Option<String> {
        self.lock()
            .store
            .get(domain, path, name)
            .map(|cookie| cookie.value().to_string())
    }

    /// Apaga um cookie; devolve `false` se ele não existir.
    pub fn remove(&self, domain: &str, path: &str, name: &str) -> bool {
        self.lock().store.remove(domain, path, name).is_some()
    }

    /// Apaga todos os cookies.
    pub fn clear(&self) {
        self.lock().store.clear();
    }

    /// Serializa os cookies persistentes e não expirados. O texto contém os valores: é segredo e
    /// não deve ser gravado dentro do workspace.
    pub fn to_json(&self) -> Result<String, TransportError> {
        let failed = || TransportError::invalid_request("Não foi possível serializar os cookies.");
        let mut buffer = Vec::new();
        cookie_store::serde::json::save(&self.lock().store, &mut buffer).map_err(|_| failed())?;
        String::from_utf8(buffer).map_err(|_| failed())
    }

    /// Substitui o conteúdo pelo de um JSON de [`CookieJar::to_json`], reaplicando as regras do
    /// jar. Cookies de sessão e expirados são descartados; em caso de erro, nada muda.
    pub fn load_json(&self, json: &str) -> Result<(), TransportError> {
        // O erro original é omitido porque pode citar trechos do conteúdo.
        let loaded = cookie_store::serde::json::load(json.as_bytes())
            .map_err(|_| TransportError::invalid_request("JSON de cookies inválido."))?;

        let mut state = self.lock();
        state.store.clear();
        for cookie in loaded.iter_unexpired() {
            if !cookie.is_persistent()
                || (!state.has_suffix_list && !matches!(cookie.domain, CookieDomain::HostOnly(_)))
            {
                continue;
            }
            let origin = format!("https://{}/", String::from(&cookie.domain));
            if let Ok(origin) = Url::parse(&origin) {
                // Cookies recusados pelas regras do jar são apenas ignorados.
                let _ = state.store.insert(cookie.clone(), &origin);
            }
        }
        Ok(())
    }

    /// Guarda os `Set-Cookie` de uma resposta recebida de `url`.
    pub(crate) fn store_response(&self, url: &Url, headers: &HeaderMap) {
        let mut state = self.lock();
        if !state.enabled {
            return;
        }
        for value in headers.get_all(SET_COOKIE) {
            let Ok(text) = std::str::from_utf8(value.as_bytes()) else {
                continue;
            };
            let Ok(mut cookie) = RawCookie::parse(text) else {
                continue;
            };
            if !state.has_suffix_list
                && let Some(domain) = cookie.domain()
                // `Domain` vazio é ignorado, como manda a RFC 6265.
                && !domain.is_empty()
            {
                if !url
                    .host_str()
                    .is_some_and(|host| host.eq_ignore_ascii_case(domain))
                {
                    continue;
                }
                cookie.unset_domain();
            }
            // Cookies recusados (domínio alheio, sufixo público) são apenas ignorados.
            let _ = state.store.insert_raw(&cookie, url);
        }
    }

    /// Junta os cookies de `url` aos cabeçalhos num único `Cookie` sensível.
    ///
    /// Os pares escritos na requisição têm precedência sobre os de mesmo nome do jar.
    pub(crate) fn apply(&self, url: &Url, headers: &mut Vec<(HeaderName, HeaderValue)>) {
        let state = self.lock();
        if !state.enabled {
            return;
        }

        let mut manual_names: Vec<&[u8]> = Vec::new();
        let mut pairs: Vec<Vec<u8>> = Vec::new();
        let mut has_manual = false;
        for (_, value) in headers.iter().filter(|(name, _)| name == COOKIE) {
            has_manual = true;
            for pair in value.as_bytes().split(|byte| *byte == b';') {
                let pair = pair.trim_ascii();
                if pair.is_empty() {
                    continue;
                }
                let name = pair.split(|byte| *byte == b'=').next().unwrap_or(pair);
                manual_names.push(name.trim_ascii());
                pairs.push(pair.to_vec());
            }
        }

        let mut matching = state.store.matches(url);
        // Caminho mais específico primeiro (RFC 6265, seção 5.4).
        matching.sort_by(|left, right| {
            let (left_path, right_path) = (String::from(&left.path), String::from(&right.path));
            (right_path.len(), left.name()).cmp(&(left_path.len(), right.name()))
        });
        let mut from_jar = false;
        for cookie in matching {
            // `cookie_store` trata loopback como seguro; aqui `Secure` exige `https`.
            if (cookie.secure() == Some(true) && url.scheme() != "https")
                || manual_names.contains(&cookie.name().as_bytes())
            {
                continue;
            }
            let pair = format!("{}={}", cookie.name(), cookie.value()).into_bytes();
            // Um valor que não cabe num cabeçalho não pode invalidar os demais.
            if HeaderValue::from_bytes(&pair).is_ok() {
                pairs.push(pair);
                from_jar = true;
            }
        }

        if !has_manual && !from_jar {
            return;
        }
        let Ok(mut merged) = HeaderValue::from_bytes(&pairs.join(&b"; "[..])) else {
            return;
        };
        merged.set_sensitive(true);
        headers.retain(|(name, _)| name != COOKIE);
        headers.push((COOKIE, merged));
    }
}

impl Default for CookieJar {
    fn default() -> Self {
        Self::new()
    }
}

/// Dois jars são iguais quando compartilham o mesmo conteúdo.
impl PartialEq for CookieJar {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.state, &other.state)
    }
}

impl Eq for CookieJar {}

impl fmt::Debug for CookieJar {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.lock();
        formatter
            .debug_struct("CookieJar")
            .field("enabled", &state.enabled)
            .field("cookie_count", &state.store.iter_unexpired().count())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merged_cookie_header_is_single_and_sensitive() {
        let url = Url::parse("http://exemplo.com/").unwrap();
        let mut response = HeaderMap::new();
        response.append(SET_COOKIE, HeaderValue::from_static("a=jar"));
        response.append(SET_COOKIE, HeaderValue::from_static("b=jar"));
        let jar = CookieJar::new();
        jar.store_response(&url, &response);

        let mut headers = vec![
            (COOKIE, HeaderValue::from_static("a=manual;")),
            (COOKIE, HeaderValue::from_static("c=manual")),
        ];
        jar.apply(&url, &mut headers);

        assert_eq!(headers.len(), 1);
        assert_eq!(headers[0].1, "a=manual; c=manual; b=jar");
        assert!(headers[0].1.is_sensitive());

        let other = Url::parse("http://outro.com/").unwrap();
        let mut only_manual = vec![(COOKIE, HeaderValue::from_static("c=manual"))];
        jar.apply(&other, &mut only_manual);
        assert!(only_manual[0].1.is_sensitive());
    }
}
