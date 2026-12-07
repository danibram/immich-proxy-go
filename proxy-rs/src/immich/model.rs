pub(crate) mod bucket;

use chrono::{DateTime, FixedOffset, SecondsFormat};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{DeserializeOwned, Error},
};
use serde_json::Value;
use std::borrow::Cow;

use crate::immich::ApiError;

#[derive(Clone, Serialize)]
#[serde(transparent)]
struct Timestamp(Cow<'static, str>);

impl Default for Timestamp {
    fn default() -> Self {
        Self("0001-01-01T00:00:00Z".into())
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = String::deserialize(d)?;
        let time = DateTime::parse_from_rfc3339(&value).map_err(D::Error::custom)?;
        Ok(Self::from_time(time))
    }
}

impl Timestamp {
    fn from_time(time: DateTime<FixedOffset>) -> Self {
        let mut stamp = time.to_rfc3339_opts(SecondsFormat::Nanos, true);
        let zone = 29;
        let trimmed = stamp[20..zone].trim_end_matches('0').len();
        stamp.replace_range(if trimmed == 0 { 19 } else { 20 + trimmed }..zone, "");
        Self(stamp.into())
    }
}

#[derive(Default, Serialize)]
#[serde(transparent)]
struct Duration(String);

impl<'de> Deserialize<'de> for Duration {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match Value::deserialize(d)? {
            Value::String(s) => Ok(Self(s)),
            Value::Number(n) => {
                let ms = n.as_f64().unwrap_or_default();
                if ms <= 0. {
                    return Ok(Self::default());
                }
                let ms = ms as i64;
                Ok(Self(format!(
                    "{}:{:02}:{:02}.{:03}000",
                    ms / 3600000,
                    ms / 60000 % 60,
                    ms / 1000 % 60,
                    ms % 1000
                )))
            }
            _ => Err(D::Error::custom("invalid asset duration")),
        }
    }
}

fn zero<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

fn apply_model_defaults(value: &mut Value) {
    match value {
        Value::Object(fields) => fields.retain(|_, field| {
            if field.is_null() {
                return false;
            }
            apply_model_defaults(field);
            true
        }),
        Value::Array(records) => {
            for record in records {
                if record.is_null() {
                    *record = Value::Object(Default::default());
                } else {
                    apply_model_defaults(record);
                }
            }
        }
        _ => {}
    }
}

pub(crate) fn decode<T: DeserializeOwned>(mut value: Value) -> Result<T, ApiError> {
    apply_model_defaults(&mut value);
    serde_json::from_value(value).map_err(|_| ApiError::Internal)
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct SharedLink {
    pub(crate) id: String,
    key: String,
    pub(crate) r#type: String,
    user_id: String,
    created_at: Timestamp,
    expires_at: Option<Timestamp>,
    pub(crate) allow_upload: bool,
    pub(crate) allow_download: bool,
    pub(crate) show_metadata: bool,
    #[serde(skip_serializing_if = "zero")]
    pub(crate) download_quality: String,
    #[serde(skip_serializing_if = "zero")]
    pub(crate) zoom_quality: String,
    description: String,
    #[serde(skip_serializing_if = "zero")]
    password: String,
    #[serde(skip_serializing_if = "zero")]
    token: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) album: Option<Album>,
    pub(crate) assets: Option<Vec<Asset>>,
    #[serde(skip_deserializing, skip_serializing_if = "Vec::is_empty")]
    pub(crate) remaining_months: Vec<String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Album {
    pub(crate) id: String,
    pub(crate) album_name: String,
    pub(crate) description: String,
    created_at: Timestamp,
    updated_at: Timestamp,
    pub(crate) album_thumbnail_asset_id: String,
    shared: bool,
    has_shared_link: bool,
    start_date: Option<Timestamp>,
    end_date: Option<Timestamp>,
    pub(crate) assets: Option<Vec<Asset>>,
    pub(crate) asset_count: i64,
    owner: Option<User>,
    owner_id: String,
    album_users: Option<Vec<AlbumUser>>,
    is_activity_enabled: bool,
    order: String,
    last_modified_asset_timestamp: Option<Timestamp>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct AlbumUser {
    user: User,
    role: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Asset {
    pub(crate) id: String,
    device_asset_id: String,
    device_id: String,
    owner_id: String,
    pub(crate) r#type: String,
    original_path: String,
    pub(crate) original_file_name: String,
    #[serde(skip_serializing_if = "zero")]
    pub(crate) original_mime_type: String,
    thumbhash: String,
    file_created_at: Timestamp,
    file_modified_at: Timestamp,
    local_date_time: Timestamp,
    updated_at: Timestamp,
    is_favorite: bool,
    is_archived: bool,
    pub(crate) is_trashed: bool,
    is_offline: bool,
    duration: Duration,
    #[serde(skip_serializing_if = "Option::is_none")]
    exif_info: Option<ExifInfo>,
    #[serde(skip_serializing_if = "zero")]
    ratio: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    live_photo_video_id: Option<String>,
    #[serde(skip_serializing_if = "empty_list")]
    people: Option<Vec<Person>>,
    checksum: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    stack: Option<Stack>,
    #[serde(skip_serializing_if = "Option::is_none")]
    duplicate_id: Option<String>,
    has_metadata: bool,
}

impl SharedLink {
    pub(crate) fn remaining_access(
        &self,
        maximum: std::time::Duration,
    ) -> Option<std::time::Duration> {
        if self.expires_at.is_none() {
            return Some(maximum);
        }
        (self.access_deadline()? - chrono::Utc::now().fixed_offset())
            .to_std()
            .ok()
    }

    pub(crate) fn access_deadline(&self) -> Option<DateTime<FixedOffset>> {
        DateTime::parse_from_rfc3339(&self.expires_at.as_ref()?.0).ok()
    }

    pub(crate) fn expired(&self) -> bool {
        self.access_deadline()
            .is_some_and(|t| t < chrono::Utc::now())
    }

    pub(crate) fn redact(&mut self) {
        self.token.clear();
        self.password.clear();
        self.user_id.clear();
        redact_assets(&mut self.assets, self.show_metadata);
        if let Some(album) = &mut self.album {
            album.owner = None;
            album.owner_id.clear();
            album.album_users = None;
            redact_assets(&mut album.assets, self.show_metadata);
        }
    }
}

fn redact_assets(assets: &mut Option<Vec<Asset>>, metadata: bool) {
    assets.get_or_insert_with(Vec::new).retain_mut(|asset| {
        if asset.is_trashed {
            return false;
        }
        asset.redact(metadata);
        true
    });
}

impl Asset {
    pub(crate) fn redact(&mut self, metadata: bool) {
        self.original_path.clear();
        self.owner_id.clear();
        self.device_id.clear();
        self.device_asset_id.clear();
        self.checksum.clear();
        self.duplicate_id = None;
        if metadata {
            if let Some(exif) = &mut self.exif_info {
                exif.latitude = 0.0;
                exif.longitude = 0.0;
            }
        } else {
            self.exif_info = None;
            self.people = None;
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ExifInfo {
    #[serde(skip_serializing_if = "zero")]
    make: String,
    #[serde(skip_serializing_if = "zero")]
    model: String,
    #[serde(skip_serializing_if = "zero")]
    exif_image_width: f64,
    #[serde(skip_serializing_if = "zero")]
    exif_image_height: f64,
    #[serde(skip_serializing_if = "zero")]
    file_size_in_byte: i64,
    #[serde(skip_serializing_if = "zero")]
    orientation: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    date_time_original: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    modify_date: Option<Timestamp>,
    #[serde(skip_serializing_if = "zero")]
    time_zone: String,
    #[serde(skip_serializing_if = "zero")]
    lens_model: String,
    #[serde(skip_serializing_if = "zero")]
    f_number: f64,
    #[serde(skip_serializing_if = "zero")]
    focal_length: f64,
    #[serde(skip_serializing_if = "zero")]
    iso: f64,
    #[serde(skip_serializing_if = "zero")]
    exposure_time: String,
    #[serde(skip_serializing_if = "zero")]
    latitude: f64,
    #[serde(skip_serializing_if = "zero")]
    longitude: f64,
    #[serde(skip_serializing_if = "zero")]
    city: String,
    #[serde(skip_serializing_if = "zero")]
    state: String,
    #[serde(skip_serializing_if = "zero")]
    country: String,
    #[serde(skip_serializing_if = "zero")]
    description: String,
    #[serde(skip_serializing_if = "zero")]
    projection_type: String,
    #[serde(skip_serializing_if = "zero")]
    rating: f64,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct User {
    id: String,
    email: String,
    name: String,
    profile_image_path: String,
    avatar_color: String,
    profile_changed_at: Timestamp,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Person {
    id: String,
    name: String,
    #[serde(skip_serializing_if = "zero")]
    birth_date: String,
    thumbnail_path: String,
    is_hidden: bool,
    updated_at: Timestamp,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Stack {
    id: String,
    primary_asset_id: String,
    asset_count: i64,
}

fn empty_list<T>(list: &Option<Vec<T>>) -> bool {
    list.as_ref().is_none_or(Vec::is_empty)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keeps_only_fields_in_the_go_asset_model() {
        let data: Asset = decode(json!({
            "originalMimeType": null,
            "people": [],
            "deviceId": null,
            "internalField": "hidden",
            "duration": 3_720_001,
            "fileCreatedAt": "2024-01-02T03:04:05.001200000+01:00"
        }))
        .unwrap();
        let data = serde_json::to_value(data).unwrap();
        assert_eq!(data["type"], "");
        assert_eq!(data["deviceId"], "");
        assert_eq!(data["duration"], "1:02:00.001000");
        assert_eq!(data["fileCreatedAt"], "2024-01-02T03:04:05.0012+01:00");
        assert_eq!(data["updatedAt"], "0001-01-01T00:00:00Z");
        for absent in ["people", "internalField", "originalMimeType"] {
            assert!(data.get(absent).is_none());
        }
    }

    #[test]
    fn null_entries_keep_their_position_and_use_record_defaults() {
        let link: SharedLink = decode(json!({
            "assets": [null, {}, {"id": "last", "people": [null]}],
            "album": {"assets": null, "albumUsers": [null, {}]}
        }))
        .unwrap();
        let data = serde_json::to_value(link).unwrap();
        assert_eq!(data["assets"][0], data["assets"][1]);
        assert_eq!(data["assets"][0]["id"], "");
        assert_eq!(data["assets"][2]["id"], "last");
        assert_eq!(data["assets"][2]["people"][0]["name"], "");
        assert!(data["album"]["assets"].is_null());
        assert_eq!(
            data["album"]["albumUsers"][0],
            data["album"]["albumUsers"][1]
        );
        let empty: SharedLink = decode(json!({"assets": []})).unwrap();
        assert_eq!(serde_json::to_value(empty).unwrap()["assets"], json!([]));
    }

    #[test]
    fn rejects_an_invalid_expiration() {
        assert!(matches!(
            decode::<SharedLink>(json!({"expiresAt":"yesterday"})),
            Err(ApiError::Internal)
        ));
    }
}
