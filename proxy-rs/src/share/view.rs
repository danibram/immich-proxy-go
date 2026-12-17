use super::{AccessPolicy, policy::LinkPermissions};
use crate::{
    config::OptionsConfig,
    immich::model::{Album, Asset, SharedLink},
};

impl SharedLink {
    pub(crate) fn is_album(&self) -> bool {
        self.r#type == "ALBUM"
    }

    pub(crate) fn album_id(&self) -> Option<&str> {
        let id = self.album.as_ref()?.id.as_str();
        (self.is_album() && !id.is_empty()).then_some(id)
    }

    pub(super) fn policy(&self, options: &OptionsConfig) -> AccessPolicy {
        let permissions = LinkPermissions {
            download: self.allow_download,
            upload: self.allow_upload,
            metadata: self.show_metadata,
            expiry: self.expiry,
        };
        AccessPolicy::new(permissions, options)
    }
}

impl Album {
    pub(super) fn cover_id(&self) -> Option<&str> {
        let cover = self.album_thumbnail_asset_id.as_str();
        let assets = self.assets.as_deref().unwrap_or_default();
        if !cover.is_empty()
            && !assets
                .iter()
                .any(|asset| asset.id == cover && !asset.visible())
        {
            return Some(cover);
        }
        assets
            .iter()
            .find(|asset| asset.visible() && !asset.id.is_empty())
            .map(|asset| asset.id.as_str())
    }
}

impl Asset {
    pub(crate) fn visible(&self) -> bool {
        !self.is_trashed
    }
}

impl AccessPolicy {
    pub(super) fn public_view(self, mut link: SharedLink) -> SharedLink {
        link.zoom_quality = if self.fullsize() {
            "fullsize"
        } else {
            "preview"
        }
        .into();
        link.show_metadata = self.privacy.show_metadata;
        link.allow_download = self.download();
        link.allow_playback = self.authorize(super::LinkOperation::Playback).is_ok();
        link.allow_upload = self.authorize(super::LinkOperation::Upload).is_ok();
        link.download_quality = self.privacy.download_quality.into();
        self.filter_assets(link.assets.get_or_insert_with(Vec::new));
        if let Some(album) = &mut link.album {
            self.filter_assets(album.assets.get_or_insert_with(Vec::new));
        }
        link
    }

    pub(super) fn filter_assets(self, assets: &mut Vec<Asset>) {
        assets.retain_mut(|asset| self.prepare_asset(asset));
    }

    pub(super) fn prepare_asset(self, asset: &mut Asset) -> bool {
        if !asset.visible() {
            return false;
        }
        if !self.privacy.show_metadata {
            asset.hide_metadata();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Config, immich::model};
    use serde_json::json;

    #[test]
    fn public_view_advertises_fullsize_independently_of_downloads() {
        let link: SharedLink = model::decode(json!({"allowDownload":true})).unwrap();
        let mut options = Config::default().options;
        options.allow_download = false;
        options.max_zoom_quality = "fullsize".into();
        let view = link.policy(&options).public_view(link);
        assert!(!view.allow_download);
        assert_eq!(view.zoom_quality, "fullsize");
    }

    #[test]
    fn only_album_links_with_an_id_target_an_album() {
        for (kind, id, expected) in [
            ("INDIVIDUAL", "photos", None),
            ("ALBUM", "", None),
            ("ALBUM", "photos", Some("photos")),
        ] {
            let link: SharedLink = model::decode(json!({"type":kind, "album":{"id":id}})).unwrap();
            assert_eq!(link.album_id(), expected);
        }
    }

    #[test]
    fn single_asset_and_month_follow_the_same_visibility_rules() {
        let link = SharedLink::default();
        let policy = link.policy(&Config::default().options);
        let mut assets: Vec<Asset> = model::decode(json!([
            {"id":"hidden","isTrashed":true}, {"id":"visible","exifInfo":{"model":"camera"}}
        ]))
        .unwrap();
        assert!(!policy.prepare_asset(&mut assets[0]));
        policy.filter_assets(&mut assets);
        assert_eq!(assets.len(), 1);
        assert_eq!(assets[0].id, "visible");
        assert!(
            serde_json::to_value(&assets[0])
                .unwrap()
                .get("exifInfo")
                .is_none()
        );
    }

    #[test]
    fn public_link_scrubs_album_and_individual_assets() {
        let asset = json!({"deviceAssetId":"private", "ownerId":"owner", "originalPath":"/private/path", "checksum":"digest",
            "exifInfo":{"latitude":44,"longitude":12,"model":"camera"}, "people":[{"name":"Ada"}], "duplicateId":"other"});
        let raw = json!({"userId":"owner","token":"token","password":"secret","assets":[asset,{"isTrashed":true}],
            "album":{"owner":{"email":"private"},"albumUsers":[{}],"assets":[asset]}});
        let mut typed: model::SharedLink = model::decode(raw).unwrap();
        typed.show_metadata = true;
        let mut options = Config::default().options;
        options.show_metadata = true;
        let typed = typed.policy(&options).public_view(typed);
        let link = serde_json::to_value(&typed).unwrap();
        assert!(link.get("token").is_none());
        assert!(link.get("password").is_none());
        assert_eq!(link["assets"].as_array().unwrap().len(), 1);
        assert_eq!(link["userId"], "");
        assert_eq!(link["album"]["owner"], json!(null));
        assert_eq!(link["album"]["albumUsers"], json!(null));
        for a in [&link["assets"][0], &link["album"]["assets"][0]] {
            for key in [
                "originalPath",
                "deviceId",
                "deviceAssetId",
                "ownerId",
                "checksum",
            ] {
                assert_eq!(a[key], "");
            }
            assert_eq!(a["exifInfo"], json!({"model":"camera"}));
            assert!(a.get("duplicateId").is_none());
        }
        options.show_metadata = false;
        let typed = typed.policy(&options).public_view(typed);
        let link = serde_json::to_value(typed).unwrap();
        assert!(link["assets"][0].get("people").is_none());
        assert!(link["album"]["assets"][0].get("exifInfo").is_none());
    }
}
