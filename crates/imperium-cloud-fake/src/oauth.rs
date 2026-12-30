//! `/oauth/authorize`, `/oauth/token` and `/oauth/device/code`.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use axum::extract::rejection::{FormRejection, QueryRejection};
use axum::extract::{Form, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use imperium_cloud_client::oauth::{
    AUTH_CODE_TTL_SECS, AccountInfo, AuthorizeQuery, DEVICE_CODE_TTL_SECS, DeviceAuthorization,
    DeviceCodeRequest, DeviceKeyKind, OAuthError, OAuthErrorCode, TokenRequest, TokenResponse,
    challenge_s256, is_loopback_redirect, is_valid_verifier, redirect_with_code,
    redirect_with_error,
};
use imperium_cloud_client::scenario::Scenario;

use crate::util::{json_response, no_store, oauth_error, random_base62, random_from};
use crate::world::{
    AuthCode, AuthorizeOutcome, DeviceGrant, DeviceOutcome, Shared, World, authenticate,
    scenario_of,
};

/// RFC 8628's suggested alphabet: no vowels and no look-alike characters.
const USER_CODE_ALPHABET: &[u8] = b"BCDFGHJKLMNPQRSTVWXZ";
const SCOPE: &str = "inference read_account relay";

fn invalid(description: &str) -> Response {
    oauth_error(&OAuthError::new(
        OAuthErrorCode::InvalidRequest,
        description,
    ))
}

fn failure(code: OAuthErrorCode, description: &str) -> Response {
    oauth_error(&OAuthError::new(code, description))
}

fn token_response(world: &mut World, label: &str) -> Response {
    let key = world.mint_active_key(label);
    let mut response = json_response(
        200,
        &TokenResponse {
            access_token: key,
            token_type: "Bearer".to_string(),
            scope: SCOPE.to_string(),
            key_kind: DeviceKeyKind::Computer,
            account: AccountInfo {
                email: world.cfg.account_email.clone(),
                provider: world.cfg.account_provider,
            },
        },
    );
    no_store(&mut response);
    response
}

fn redirect(location: &str) -> Response {
    let mut response = Response::new(axum::body::Body::empty());
    *response.status_mut() = StatusCode::FOUND;
    if let Ok(value) = HeaderValue::from_str(location) {
        response.headers_mut().insert(header::LOCATION, value);
    }
    no_store(&mut response);
    response
}

/// `GET /oauth/authorize`: stands in for the browser page. It ends in a redirect to the loopback
/// URI, approved, denied or with a wrong `state` as scripted.
pub(crate) async fn authorize(
    State(world): State<Shared>,
    headers: HeaderMap,
    query: Result<Query<AuthorizeQuery>, QueryRejection>,
) -> Response {
    let Ok(Query(query)) = query else {
        return invalid("malformed query");
    };
    // An invalid redirect URI is never redirected to.
    if !is_loopback_redirect(&query.redirect_uri) {
        return invalid(
            "redirect_uri must be http://127.0.0.1:<port>/oauth/callback or http://[::1]:<port>/oauth/callback",
        );
    }
    if let Err(error) = query.validate_parameters() {
        return redirect(&redirect_with_error(
            &query.redirect_uri,
            error.error,
            &query.state,
        ));
    }
    let mut w = world.lock().expect("fake world lock");
    let key = authenticate(&w, &headers);
    let outcome = match scenario_of(key.as_ref(), &headers) {
        Some(Scenario::OauthApprove) => AuthorizeOutcome::Approve,
        Some(Scenario::OauthDeny) => AuthorizeOutcome::Deny,
        _ => w
            .authorize_script
            .pop_front()
            .unwrap_or(AuthorizeOutcome::Approve),
    };
    if matches!(
        outcome,
        AuthorizeOutcome::Deny | AuthorizeOutcome::NoPasskey
    ) {
        return redirect(&redirect_with_error(
            &query.redirect_uri,
            OAuthErrorCode::AccessDenied,
            &query.state,
        ));
    }
    let code = random_base62(32);
    w.codes.insert(
        code.clone(),
        AuthCode {
            client_id: query.client_id.clone(),
            challenge: query.code_challenge.clone(),
            redirect_uri: query.redirect_uri.clone(),
            created: Instant::now(),
            used: false,
        },
    );
    let state = if outcome == AuthorizeOutcome::WrongState {
        format!("{}-tampered", query.state)
    } else {
        query.state.clone()
    };
    redirect(&redirect_with_code(&query.redirect_uri, &code, &state))
}

/// `POST /oauth/token`: the code exchange and the device-code poll.
pub(crate) async fn token(
    State(world): State<Shared>,
    form: Result<Form<HashMap<String, String>>, FormRejection>,
) -> Response {
    let Ok(Form(form)) = form else {
        return invalid("the body must be application/x-www-form-urlencoded");
    };
    let request = match TokenRequest::from_form(&form) {
        Ok(request) => request,
        Err(error) => return oauth_error(&error),
    };
    let mut w = world.lock().expect("fake world lock");
    match request {
        TokenRequest::AuthorizationCode {
            code,
            redirect_uri,
            code_verifier,
            client_id,
        } => exchange_code(&mut w, &code, &client_id, &redirect_uri, &code_verifier),
        TokenRequest::DeviceCode { device_code, .. } => poll_device(&mut w, &device_code),
    }
}

fn exchange_code(
    w: &mut World,
    code: &str,
    client_id: &str,
    redirect_uri: &str,
    verifier: &str,
) -> Response {
    if !is_valid_verifier(verifier) {
        return invalid("code_verifier is not a legal PKCE verifier");
    }
    let Some(entry) = w.codes.get_mut(code) else {
        return failure(OAuthErrorCode::InvalidGrant, "unknown authorization code");
    };
    // A code works once, whatever happens next.
    let reused = entry.used;
    entry.used = true;
    if reused {
        return failure(
            OAuthErrorCode::InvalidGrant,
            "authorization code already used",
        );
    }
    if entry.created.elapsed() > Duration::from_secs(AUTH_CODE_TTL_SECS) {
        return failure(OAuthErrorCode::InvalidGrant, "authorization code expired");
    }
    if entry.client_id != client_id {
        return failure(
            OAuthErrorCode::InvalidGrant,
            "the code was issued to another client",
        );
    }
    if entry.redirect_uri != redirect_uri {
        return failure(OAuthErrorCode::InvalidGrant, "redirect_uri does not match");
    }
    if challenge_s256(verifier) != entry.challenge {
        return failure(OAuthErrorCode::InvalidGrant, "PKCE verification failed");
    }
    token_response(w, "device key (authorization code)")
}

fn poll_device(w: &mut World, device_code: &str) -> Response {
    let step = w.cfg.slow_down_step_secs;
    let Some(grant) = w.devices.get_mut(device_code) else {
        return failure(OAuthErrorCode::InvalidGrant, "unknown device code");
    };
    let now = Instant::now();
    if grant.outcome == DeviceOutcome::Expire || now > grant.expires {
        return failure(OAuthErrorCode::ExpiredToken, "the device code expired");
    }
    grant.polls += 1;
    let too_fast = grant
        .last_poll
        .is_some_and(|last| now.duration_since(last) < Duration::from_secs(grant.interval_secs));
    let forced = grant.outcome == DeviceOutcome::SlowDown && grant.polls == 1;
    grant.last_poll = Some(now);
    if too_fast || forced {
        grant.interval_secs += step;
        return failure(OAuthErrorCode::SlowDown, "polling too fast");
    }
    grant.accepted_polls += 1;
    let accepted = grant.accepted_polls;
    let outcome = grant.outcome;
    match outcome {
        DeviceOutcome::SlowDown | DeviceOutcome::Approve if accepted >= approve_at(outcome) => {
            w.devices.remove(device_code);
            token_response(w, "device key (device flow)")
        }
        DeviceOutcome::Deny if accepted >= 2 => {
            w.devices.remove(device_code);
            failure(OAuthErrorCode::AccessDenied, "the user denied the request")
        }
        _ => failure(OAuthErrorCode::AuthorizationPending, "waiting for the user"),
    }
}

/// The accepted poll on which an approved device code succeeds: the second (pending first), or
/// the first after a forced `slow_down`.
fn approve_at(outcome: DeviceOutcome) -> u32 {
    if outcome == DeviceOutcome::SlowDown {
        1
    } else {
        2
    }
}

/// `POST /oauth/device/code`.
pub(crate) async fn device_code(
    State(world): State<Shared>,
    headers: HeaderMap,
    form: Result<Form<HashMap<String, String>>, FormRejection>,
) -> Response {
    let Ok(Form(form)) = form else {
        return invalid("the body must be application/x-www-form-urlencoded");
    };
    if let Err(error) = DeviceCodeRequest::from_form(&form) {
        return oauth_error(&error);
    }
    let mut w = world.lock().expect("fake world lock");
    let key = authenticate(&w, &headers);
    let outcome = match scenario_of(key.as_ref(), &headers) {
        Some(Scenario::DeviceApprove) => DeviceOutcome::Approve,
        Some(Scenario::DeviceDeny) => DeviceOutcome::Deny,
        Some(Scenario::DeviceExpire) => DeviceOutcome::Expire,
        Some(Scenario::DeviceSlowDown) => DeviceOutcome::SlowDown,
        _ => w
            .device_script
            .pop_front()
            .unwrap_or(DeviceOutcome::Approve),
    };
    let device_code = random_base62(40);
    let user_code = random_from(USER_CODE_ALPHABET, 8);
    let interval = w.cfg.device_interval_secs;
    w.devices.insert(
        device_code.clone(),
        DeviceGrant {
            outcome,
            interval_secs: interval,
            last_poll: None,
            accepted_polls: 0,
            polls: 0,
            expires: Instant::now() + Duration::from_secs(DEVICE_CODE_TTL_SECS),
        },
    );
    let mut response = json_response(
        200,
        &DeviceAuthorization {
            verification_uri_complete: Some(format!(
                "https://account.example.test/device?user_code={user_code}"
            )),
            device_code,
            user_code,
            verification_uri: "https://account.example.test/device".to_string(),
            expires_in: DEVICE_CODE_TTL_SECS,
            interval,
        },
    );
    no_store(&mut response);
    response
}
