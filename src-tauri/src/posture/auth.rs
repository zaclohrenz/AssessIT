//! Signing in, without any command-line tool.
//!
//! Google and Microsoft: your browser opens the provider's own sign-in page (authorization code with PKCE).
//! The code comes back to a listener on 127.0.0.1 on this machine, so nothing is copied or typed.
//! AWS: the console's own sign-in page, like `aws login` (see the end of this file). Keys in the environment also work.

use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::engine::{pct, CommandLog, SourceError};

fn b64url(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn random_b64(n: usize) -> String {
    let mut buf = vec![0u8; n];
    getrandom::fill(&mut buf).expect("system random");
    b64url(&buf)
}

/// RFC 7636: BASE64URL(SHA256(verifier)).
pub fn pkce_challenge(verifier: &str) -> String {
    b64url(&Sha256::digest(verifier.as_bytes()))
}

pub struct Login<'a> {
    pub authorize_url: &'a str,
    pub token_url: &'a str,
    pub client_id: &'a str,
    pub scope: &'a str,
    pub client_secret: Option<&'a str>,
    pub extra: &'a [(&'a str, &'a str)],
}

/// Receives the browser redirect on 127.0.0.1. Only a request carrying `code` or `error` counts; anything
/// else (a favicon request, say) gets a 404 and the wait goes on.
pub fn wait_for_redirect(listener: &TcpListener, timeout: Duration, cancel: &AtomicBool) -> Option<HashMap<String, String>> {
    listener.set_nonblocking(true).ok()?;
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline && !cancel.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]);
                let target = head.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("");
                let query = target.split_once('?').map(|(_, q)| q).unwrap_or("");
                let params: HashMap<String, String> = query
                    .split('&')
                    .filter_map(|p| p.split_once('='))
                    .map(|(k, v)| {
                        let dec = |s: &str| percent_encoding::percent_decode_str(&s.replace('+', " ")).decode_utf8_lossy().into_owned();
                        (dec(k), dec(v))
                    })
                    .collect();
                if !params.contains_key("code") && !params.contains_key("error") {
                    let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    continue;
                }
                let body = "<html><body style='font-family:-apple-system,sans-serif;text-align:center;padding-top:80px'><h2>Signed in. You can close this tab.</h2></body></html>";
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                return Some(params);
            }
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    None
}

/// Opens the sign-in page, catches the code on 127.0.0.1, and exchanges it with the PKCE verifier.
pub fn oauth_browser_login(l: &Login, log: &CommandLog, open: &dyn Fn(&str), cancel: &AtomicBool, timeout: Duration) -> Result<Value, SourceError> {
    let verifier = random_b64(32);
    let state = random_b64(16);
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| SourceError(format!("couldn't listen for the sign-in redirect: {e}")))?;
    let redirect = format!("http://localhost:{}/", listener.local_addr().map_err(|e| SourceError(e.to_string()))?.port());
    let mut params: Vec<(&str, String)> = vec![
        ("client_id", l.client_id.into()),
        ("response_type", "code".into()),
        ("redirect_uri", redirect.clone()),
        ("scope", l.scope.into()),
        ("state", state.clone()),
        ("code_challenge", pkce_challenge(&verifier)),
        ("code_challenge_method", "S256".into()),
    ];
    params.extend(l.extra.iter().map(|(k, v)| (*k, (*v).to_string())));
    let query: Vec<String> = params.iter().map(|(k, v)| format!("{}={}", pct(k), pct(v))).collect();
    let url = format!("{}?{}", l.authorize_url, query.join("&"));
    log.record("GET", &format!("{} (PKCE, loopback redirect)", l.authorize_url));
    log.say(format!("Opening the sign-in page in your browser: {}", l.authorize_url));
    open(&url);
    let result = wait_for_redirect(&listener, timeout, cancel);
    drop(listener);
    let result = match result {
        Some(r) => r,
        None if cancel.load(Ordering::Relaxed) => return Err(SourceError("Cancelled.".into())),
        None => return Err(SourceError("sign-in timed out".into())),
    };
    if let Some(e) = result.get("error") {
        return Err(SourceError(format!("sign-in failed: {}", result.get("error_description").unwrap_or(e))));
    }
    if result.get("state") != Some(&state) {
        return Err(SourceError("sign-in failed: state mismatch".into()));
    }
    let mut fields: Vec<(&str, String)> = vec![
        ("grant_type", "authorization_code".into()),
        ("client_id", l.client_id.into()),
        ("code", result["code"].clone()),
        ("redirect_uri", redirect),
        ("code_verifier", verifier),
        ("scope", l.scope.into()),
    ];
    if let Some(secret) = l.client_secret {
        fields.push(("client_secret", secret.into()));
    }
    let tok = post_form(l.token_url, &fields)?;
    if tok.get("access_token").is_none() {
        let why = tok.get("error_description").or_else(|| tok.get("error")).and_then(Value::as_str).unwrap_or("unknown error");
        return Err(SourceError(format!("token exchange failed: {why}")));
    }
    log.record("OK", "browser sign-in (PKCE)");
    Ok(tok)
}

/// Trades a refresh token for an access token for another API (no browser). Used to get Azure's management token
/// from the Entra sign-in, so the person signs in once.
pub fn refresh_access(token_url: &str, client_id: &str, refresh_token: &str, scope: &str) -> Result<String, SourceError> {
    let tok = post_form(token_url, &[("grant_type", "refresh_token".into()), ("client_id", client_id.into()), ("refresh_token", refresh_token.into()), ("scope", scope.into())])?;
    match tok["access_token"].as_str() {
        Some(a) if !a.is_empty() => Ok(a.to_string()),
        _ => Err(SourceError(tok["error_description"].as_str().or(tok["error"].as_str()).unwrap_or("no access token returned").lines().next().unwrap_or("").to_string())),
    }
}

pub fn post_form(url: &str, fields: &[(&str, String)]) -> Result<Value, SourceError> {
    let resp = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .and_then(|c| c.post(url).form(fields).send())
        .map_err(|e| SourceError(format!("network error: {}", e.without_url())))?;
    resp.json::<Value>().map_err(|e| SourceError(format!("unreadable token response: {}", e.without_url())))
}

// ---------------- AWS ----------------

type HmacSha256 = Hmac<Sha256>;

fn mac(key: &[u8], msg: &str) -> Vec<u8> {
    let mut m = HmacSha256::new_from_slice(key).expect("hmac accepts any key length");
    m.update(msg.as_bytes());
    m.finalize().into_bytes().to_vec()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// iam.amazonaws.com is global (signed as us-east-1); ec2.<region>.amazonaws.com carries its region.
pub fn service_and_region(host: &str) -> Result<(String, String), SourceError> {
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() < 3 || parts[parts.len() - 2..] != ["amazonaws", "com"] {
        return Err(SourceError(format!("refusing to sign for a host that is not amazonaws.com: {host}")));
    }
    Ok(if parts.len() == 3 { (parts[0].into(), "us-east-1".into()) } else { (parts[0].into(), parts[1].into()) })
}

/// AWS Signature Version 4 for a GET with no body. Returns the request headers.
pub fn sigv4(method: &str, url: &str, access_key: &str, secret: &str, token: Option<&str>, now: chrono::DateTime<chrono::Utc>) -> Result<Vec<(String, String)>, SourceError> {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let (host, path_query) = rest.split_once('/').map(|(h, p)| (h, format!("/{p}"))).unwrap_or((rest, "/".into()));
    let (path, query) = path_query.split_once('?').unwrap_or((&path_query, ""));
    let (service, region) = service_and_region(host)?;
    Ok(sign(method, host, path, query, &service, &region, access_key, secret, token, now))
}

/// The signing steps themselves, with the service and region given. Split out so the AWS test vector can drive it.
#[allow(clippy::too_many_arguments)]
pub fn sign(method: &str, host: &str, path: &str, query: &str, service: &str, region: &str, access_key: &str, secret: &str, token: Option<&str>, now: chrono::DateTime<chrono::Utc>) -> Vec<(String, String)> {
    let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
    let day = &amz_date[..8];
    let mut pairs: Vec<(String, String)> = query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            let dec = |s: &str| percent_encoding::percent_decode_str(&s.replace('+', " ")).decode_utf8_lossy().into_owned();
            (pct(&dec(k)), pct(&dec(v)))
        })
        .collect();
    pairs.sort();
    let canonical_query = pairs.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&");
    let mut headers: Vec<(&str, String)> = vec![("host", host.to_string()), ("x-amz-date", amz_date.clone())];
    if let Some(t) = token {
        headers.push(("x-amz-security-token", t.to_string()));
    }
    headers.sort();
    let signed = headers.iter().map(|(k, _)| *k).collect::<Vec<_>>().join(";");
    let canonical_headers: String = headers.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    let payload = hex(&Sha256::digest(b""));
    let canonical = [method, if path.is_empty() { "/" } else { path }, &canonical_query, &canonical_headers, &signed, &payload].join("\n");
    let scope = format!("{day}/{region}/{service}/aws4_request");
    let to_sign = ["AWS4-HMAC-SHA256", &amz_date, &scope, &hex(&Sha256::digest(canonical.as_bytes()))].join("\n");
    let key = mac(&mac(&mac(&mac(format!("AWS4{secret}").as_bytes(), day), region), service), "aws4_request");
    let signature = hex(&mac(&key, &to_sign));
    let mut out = vec![
        ("x-amz-date".to_string(), amz_date),
        ("Authorization".to_string(), format!("AWS4-HMAC-SHA256 Credential={access_key}/{scope}, SignedHeaders={signed}, Signature={signature}")),
    ];
    if let Some(t) = token {
        out.push(("x-amz-security-token".into(), t.into()));
    }
    out
}

pub type Credentials = (String, String, Option<String>);

/// Keys from the environment, else the profile in ~/.aws/credentials. They are held in memory and used
/// only to sign requests.
pub fn load_credentials(profile: &str, env: &dyn Fn(&str) -> Option<String>, home: Option<&Path>) -> Result<Credentials, String> {
    if let (Some(k), Some(s)) = (env("AWS_ACCESS_KEY_ID"), env("AWS_SECRET_ACCESS_KEY")) {
        if !k.is_empty() && !s.is_empty() {
            return Ok((k, s, env("AWS_SESSION_TOKEN").filter(|t| !t.is_empty())));
        }
    }
    let path = home.map(|h| h.join(".aws").join("credentials"));
    let text = path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    let mut section = String::new();
    let mut values: HashMap<String, String> = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_string();
        } else if section == profile {
            if let Some((k, v)) = line.split_once('=') {
                values.insert(k.trim().to_lowercase(), v.trim().to_string());
            }
        }
    }
    if let (Some(k), Some(s)) = (values.get("aws_access_key_id"), values.get("aws_secret_access_key")) {
        return Ok((k.clone(), s.clone(), values.get("aws_session_token").cloned()));
    }
    let where_ = path.map(|p| p.display().to_string()).unwrap_or_else(|| "~/.aws/credentials".into());
    Err(format!("no AWS credentials: set AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY, or add a [{profile}] profile with keys to {where_}. IAM Identity Center (SSO) profiles are not supported yet."))
}


// ---------------- AWS browser sign-in ----------------
//
// The same sign-in the AWS CLI's `aws login` uses: the browser signs in to the console, the code comes back to a
// listener on 127.0.0.1, and AWS Sign-In trades it for short-lived keys (15 minutes, then refreshed) that sign
// ordinary requests. Each token request carries a DPoP proof: a JWT signed with a key made for this sign-in, so a
// stolen token is useless without it. Nothing is written to disk. Identities: root, IAM users with the
// SignInLocalDevelopmentAccess policy, and federated console sign-in. IAM Identity Center users sign in differently.

const AWS_CLIENT_ID: &str = "arn:aws:signin:::devtools/same-device";
const AWS_SIGNIN_REGION: &str = "us-east-1";

pub struct AwsSession {
    pub key: String,
    pub secret: String,
    pub token: String,
    /// Account the console session belongs to, when the sign-in says.
    pub account: Option<String>,
    expires: Instant,
    refresh: String,
    dpop: p256::ecdsa::SigningKey,
    base: String,
}

pub(super) fn dpop_proof(key: &p256::ecdsa::SigningKey, url: &str) -> String {
    use p256::ecdsa::signature::Signer;
    let point = key.verifying_key().to_encoded_point(false);
    let jwk = serde_json::json!({ "kty": "EC", "crv": "P-256", "x": b64url(point.x().map(|x| x.as_slice()).unwrap_or(&[])), "y": b64url(point.y().map(|y| y.as_slice()).unwrap_or(&[])) });
    let header = serde_json::json!({ "typ": "dpop+jwt", "alg": "ES256", "jwk": jwk });
    let payload = serde_json::json!({ "htm": "POST", "htu": url, "iat": chrono::Utc::now().timestamp(), "jti": random_b64(16) });
    let input = format!("{}.{}", b64url(header.to_string().as_bytes()), b64url(payload.to_string().as_bytes()));
    let sig: p256::ecdsa::Signature = key.sign(input.as_bytes());
    format!("{input}.{}", b64url(&sig.to_bytes()))
}

fn aws_token_request(base: &str, key: &p256::ecdsa::SigningKey, body: Value) -> Result<Value, SourceError> {
    let url = format!("{base}/v1/token");
    let resp = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .and_then(|c| c.post(&url).header("DPoP", dpop_proof(key, &url)).json(&body).send())
        .map_err(|e| SourceError(format!("network error: {}", e.without_url())))?;
    let ok = resp.status().is_success();
    let json: Value = resp.json().map_err(|e| SourceError(format!("unreadable sign-in response: {}", e.without_url())))?;
    if ok {
        return Ok(json);
    }
    let code = json.get("error").and_then(Value::as_str).unwrap_or("");
    Err(SourceError(match code {
        "INSUFFICIENT_PERMISSIONS" => "sign-in failed: this IAM user may not use browser sign-in. Ask an administrator to attach the AWS managed policy SignInLocalDevelopmentAccess (the root user and federated sign-in need nothing extra).".into(),
        "AUTHCODE_EXPIRED" => "sign-in failed: the sign-in took too long. Run the scan again.".into(),
        "TOKEN_EXPIRED" | "USER_CREDENTIALS_CHANGED" => "the AWS sign-in expired; run the scan again.".into(),
        _ => format!("sign-in failed: {}", json.get("message").and_then(Value::as_str).unwrap_or("AWS refused the request")),
    }))
}

fn session_from(tok: &Value, dpop: p256::ecdsa::SigningKey, base: String) -> Result<AwsSession, SourceError> {
    let at = &tok["accessToken"];
    let get = |k: &str| at.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from);
    let (Some(key), Some(secret), Some(token)) = (get("accessKeyId"), get("secretAccessKey"), get("sessionToken")) else {
        return Err(SourceError("sign-in failed: AWS returned no credentials".into()));
    };
    let life = tok.get("expiresIn").and_then(Value::as_u64).unwrap_or(900).saturating_sub(60).max(30);
    // The id token's subject is the console session's ARN; its fifth field is the account.
    let account = tok.get("idToken").and_then(Value::as_str).and_then(|t| t.split('.').nth(1)).and_then(|p| {
        use base64::Engine;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(p).ok()
    }).and_then(|b| serde_json::from_slice::<Value>(&b).ok()).and_then(|v| v.get("sub").and_then(Value::as_str).and_then(|s| s.split(':').nth(4).map(String::from))).filter(|a| !a.is_empty());
    Ok(AwsSession { key, secret, token, account, expires: Instant::now() + Duration::from_secs(life), refresh: tok.get("refreshToken").and_then(Value::as_str).unwrap_or("").into(), dpop, base })
}

impl AwsSession {
    /// Trades the refresh token for new keys once the current ones are about to lapse.
    pub fn renew(&mut self) -> Result<(), SourceError> {
        if Instant::now() < self.expires {
            return Ok(());
        }
        if self.refresh.is_empty() {
            return Err(SourceError("the AWS sign-in expired; run the scan again".into()));
        }
        let tok = aws_token_request(&self.base, &self.dpop, serde_json::json!({ "clientId": AWS_CLIENT_ID, "grantType": "refresh_token", "refreshToken": self.refresh }))?;
        let next = session_from(&tok, self.dpop.clone(), self.base.clone())?;
        let account = next.account.clone().or(self.account.take());
        *self = AwsSession { account, ..next };
        Ok(())
    }
}

pub fn aws_browser_login(log: &CommandLog, open: &dyn Fn(&str), cancel: &AtomicBool, timeout: Duration) -> Result<AwsSession, SourceError> {
    let base = format!("https://{AWS_SIGNIN_REGION}.signin.aws.amazon.com");
    let verifier = random_b64(48);
    let state = random_b64(16);
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|e| SourceError(e.to_string()))?;
    let dpop = p256::ecdsa::SigningKey::from_bytes((&seed).into()).map_err(|e| SourceError(format!("couldn't make the sign-in key: {e}")))?;
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| SourceError(format!("couldn't listen for the sign-in redirect: {e}")))?;
    let redirect = format!("http://127.0.0.1:{}/oauth/callback", listener.local_addr().map_err(|e| SourceError(e.to_string()))?.port());
    let params = [
        ("response_type", "code".to_string()), ("client_id", AWS_CLIENT_ID.into()), ("state", state.clone()),
        ("code_challenge_method", "SHA-256".into()), ("scope", "openid".into()), ("redirect_uri", redirect.clone()),
        ("code_challenge", pkce_challenge(&verifier)),
    ];
    let query: Vec<String> = params.iter().map(|(k, v)| format!("{}={}", pct(k), pct(v))).collect();
    log.record("GET", &format!("{base}/v1/authorize (PKCE, loopback redirect)"));
    log.say(format!("Opening the AWS sign-in page in your browser: {base}/v1/authorize"));
    open(&format!("{base}/v1/authorize?{}", query.join("&")));
    let result = wait_for_redirect(&listener, timeout, cancel);
    drop(listener);
    let result = match result {
        Some(r) => r,
        None if cancel.load(Ordering::Relaxed) => return Err(SourceError("Cancelled.".into())),
        None => return Err(SourceError("sign-in timed out".into())),
    };
    if let Some(e) = result.get("error") {
        return Err(SourceError(format!("sign-in failed: {}", result.get("error_description").unwrap_or(e))));
    }
    if result.get("state") != Some(&state) {
        return Err(SourceError("sign-in failed: state mismatch".into()));
    }
    log.record("POST", &format!("{base}/v1/token (authorization code, DPoP)"));
    let tok = aws_token_request(&base, &dpop, serde_json::json!({
        "clientId": AWS_CLIENT_ID, "grantType": "authorization_code", "code": result["code"], "codeVerifier": verifier, "redirectUri": redirect,
    }))?;
    let session = session_from(&tok, dpop, base)?;
    log.record("OK", "AWS browser sign-in (PKCE)");
    Ok(session)
}
