use chrono::{DateTime, Datelike, FixedOffset, NaiveDateTime, TimeDelta};
use serde::Deserialize;
use serde_json::Value;

use super::{Asset, Duration, Timestamp};
use crate::upstream::ApiError;

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Bucket {
    id: Option<Vec<Option<String>>>,
    is_image: Option<Vec<Option<bool>>>,
    is_favorite: Option<Vec<Option<bool>>>,
    is_trashed: Option<Vec<Option<bool>>>,
    duration: Option<Vec<Value>>,
    file_created_at: Option<Vec<Option<String>>>,
    local_offset_hours: Option<Vec<Option<f64>>>,
    ratio: Option<Vec<Option<f64>>>,
    thumbhash: Option<Vec<Option<String>>>,
    live_photo_video_id: Option<Vec<Option<String>>>,
}

fn at<T>(column: &Option<Vec<Option<T>>>, i: usize) -> Option<&T> {
    column.as_ref()?.get(i)?.as_ref()
}

fn parse_time(s: &str) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc3339(s).ok().or_else(|| {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f")
            .ok()
            .map(|t| t.and_utc().fixed_offset())
    })
}

impl Bucket {
    pub(crate) fn append(self, assets: &mut Vec<Asset>) -> Result<(), ApiError> {
        let ids = self.id.unwrap_or_default();
        assets.reserve(ids.len());
        let mut thumbhashes = self.thumbhash.unwrap_or_default().into_iter();
        let mut live_videos = self.live_photo_video_id.unwrap_or_default().into_iter();
        for (i, id) in ids.into_iter().enumerate() {
            let duration = match self.duration.as_ref().and_then(|column| column.get(i)) {
                Some(value) if !value.is_null() => {
                    Duration::deserialize(value).map_err(|_| ApiError::Internal)?
                }
                _ => Duration::default(),
            };
            let mut asset = Asset {
                id: id.unwrap_or_default(),
                r#type: if at(&self.is_image, i) == Some(&true) {
                    "IMAGE"
                } else {
                    "VIDEO"
                }
                .into(),
                is_favorite: at(&self.is_favorite, i) == Some(&true),
                is_trashed: at(&self.is_trashed, i) == Some(&true),
                duration,
                thumbhash: thumbhashes.next().flatten().unwrap_or_default(),
                live_photo_video_id: live_videos.next().flatten(),
                ratio: at(&self.ratio, i).copied().unwrap_or_default().max(0.0),
                ..Asset::default()
            };
            if let Some(created) = at(&self.file_created_at, i).and_then(|s| parse_time(s)) {
                let hours = at(&self.local_offset_hours, i).copied().unwrap_or_default();
                let offset = TimeDelta::nanoseconds((hours * 3_600_000_000_000.) as i64);
                let local = created
                    .checked_add_signed(offset)
                    .ok_or(ApiError::Internal)?;
                if !(0..=9999).contains(&created.year()) || !(0..=9999).contains(&local.year()) {
                    return Err(ApiError::Internal);
                }
                asset.file_created_at = Timestamp::from_time(created);
                asset.local_date_time = Timestamp::from_time(local);
            }
            assets.push(asset);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bucket_keeps_order_and_shifts_dates_across_midnight() {
        let bucket: Bucket = serde_json::from_value(json!({
            "id": ["first","second","third"], "isImage": [true], "isTrashed": [false,true],
            "duration": [null,90500], "ratio": [1.5], "thumbhash": [null,"hash"],
            "fileCreatedAt": ["2026-03-01T00:15:00.120","2026-03-01T23:59:00Z"],
            "localOffsetHours": [-5.5,2], "livePhotoVideoId": ["second"]
        }))
        .unwrap();
        let mut assets = vec![];
        bucket.append(&mut assets).unwrap();
        let assets = serde_json::to_value(assets).unwrap();
        assert_eq!(assets[0]["localDateTime"], "2026-02-28T18:45:00.12Z");
        assert_eq!(assets[0]["livePhotoVideoId"], "second");
        assert_eq!(assets[0]["ratio"], 1.5);
        assert_eq!(assets[1]["localDateTime"], "2026-03-02T01:59:00Z");
        assert_eq!(assets[1]["duration"], "0:01:30.500000");
        assert_eq!(assets[1]["isTrashed"], true);
        assert_eq!(assets[2]["id"], "third");
        assert_eq!(assets[2]["type"], "VIDEO");
        assert_eq!(assets[2]["thumbhash"], "");
    }
}
