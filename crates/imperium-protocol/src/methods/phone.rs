use super::*;

/// Every scope a paired phone can hold.
pub const PHONE_SCOPES: [&str; 4] = ["read", "approve", "interact", "resume"];
/// What a pairing grants when none are named.
pub const PHONE_DEFAULT_SCOPES: [&str; 2] = ["read", "approve"];

/// `phone.pair`: a one-time code a phone enters to pair with this computer.
#[derive(Debug)]
pub struct PhonePair;

impl Method for PhonePair {
    const NAME: &'static str = "phone.pair";
    type Params = PhonePairParams;
    type Result = PhonePairResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PhonePairParams {
    /// Replace the phone listener's key and certificate first (when it serves TLS): every paired
    /// phone pinned the old key and must pair again.
    #[serde(default)]
    #[ts(optional)]
    pub new_certificate: Option<bool>,
    /// The scopes to grant, from [`PHONE_SCOPES`]; [`PHONE_DEFAULT_SCOPES`] when absent
    /// (protocol 0.131). A daemon refuses one it does not know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scopes: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PhonePairResult {
    pub pairing: PairingCode,
    /// Where the phone app is served, when the phone listener is on.
    pub url: Option<String>,
    /// The SHA-256 fingerprint of the listener's certificate (uppercase hex pairs joined by
    /// colons), when it serves TLS. The user compares it with the browser's certificate details
    /// before accepting the warning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fingerprint: Option<String>,
    /// The SHA-256 of the certificate's SubjectPublicKeyInfo (lowercase hex, no separators),
    /// when it serves TLS: what a phone pins. It stays the same when the certificate is made
    /// again (on expiry, for new names, or when its file is damaged) and changes only with
    /// `new_certificate` or when the key file can no longer be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub spki_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PairingCode {
    pub code: String,
    #[ts(type = "number")]
    pub expires_in_s: u64,
}

/// `phone.devices`: paired phones.
#[derive(Debug)]
pub struct PhoneDevices;

impl Method for PhoneDevices {
    const NAME: &'static str = "phone.devices";
    type Params = PhoneDevicesParams;
    type Result = PhoneDevicesResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PhoneDevicesParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PhoneDevicesResult {
    pub devices: Vec<DeviceInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    /// `read`, `approve`.
    pub scopes: Vec<String>,
    pub paired_at: String,
}

/// `phone.revoke`: unpair a phone.
#[derive(Debug)]
pub struct PhoneRevoke;

impl Method for PhoneRevoke {
    const NAME: &'static str = "phone.revoke";
    type Params = PhoneRevokeParams;
    type Result = PhoneRevokeResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PhoneRevokeParams {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PhoneRevokeResult {
    pub found: bool,
}
