//! The credentials the REST hosts use, and where their APIs are (T3 reads them from Settings,
//! then environment variables). Nothing here is ever printed.

use std::collections::BTreeMap;

use super::ForgeKind;

#[derive(Clone, Default)]
pub struct Creds {
    pub bitbucket_access_token: String,
    pub bitbucket_email: String,
    pub bitbucket_api_token: String,
    pub gitcafe_token: String,
    pub tanstack_token: String,
    /// Cursor Origin's token, when `origin auth token` is not asked.
    pub origin_token: String,
}

impl std::fmt::Debug for Creds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Creds(..)")
    }
}

/// Invalid header values can throw errors containing credentials; they count as unset.
fn header_safe(v: &str) -> bool {
    !v.is_empty() && v.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

/// How a Bitbucket call proves who sends it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BitbucketCredential {
    AccessToken(String),
    ApiToken { email: String, token: String },
}

impl Creds {
    /// Environment variables fill what Settings left empty.
    pub fn with_env(mut self) -> Self {
        let env = |k: &str| std::env::var(k).unwrap_or_default();
        for (field, var) in [
            (
                &mut self.bitbucket_access_token,
                "OCHRE_BITBUCKET_ACCESS_TOKEN",
            ),
            (&mut self.bitbucket_email, "OCHRE_BITBUCKET_EMAIL"),
            (&mut self.bitbucket_api_token, "OCHRE_BITBUCKET_API_TOKEN"),
            (&mut self.gitcafe_token, "CAFE_TOKEN"),
            (&mut self.tanstack_token, "SRC_TOKEN"),
        ] {
            if field.is_empty() {
                *field = env(var);
            }
        }
        self
    }

    /// Settings first, then the environment (each as a whole credential, as T3).
    pub fn bitbucket(&self) -> Option<BitbucketCredential> {
        let access = &self.bitbucket_access_token;
        if header_safe(access) {
            return Some(BitbucketCredential::AccessToken(access.clone()));
        }
        (header_safe(&self.bitbucket_email) && header_safe(&self.bitbucket_api_token)).then(|| {
            BitbucketCredential::ApiToken {
                email: self.bitbucket_email.clone(),
                token: self.bitbucket_api_token.clone(),
            }
        })
    }

    pub fn token(&self, kind: ForgeKind) -> Option<String> {
        let t = match kind {
            ForgeKind::GitCafe => &self.gitcafe_token,
            ForgeKind::TanStack => &self.tanstack_token,
            ForgeKind::Origin => &self.origin_token,
            _ => return None,
        };
        header_safe(t).then(|| t.clone())
    }
}

/// Where each host's API lives when it is not the default (tests, and T3's
/// `T3CODE_BITBUCKET_API_BASE_URL`).
#[derive(Clone, Debug, Default)]
pub struct Bases(pub BTreeMap<&'static str, String>);

impl Bases {
    pub fn from_env() -> Self {
        let mut map = BTreeMap::new();
        for (kind, var) in [
            ("forgejo", "OCHRE_FORGEJO_BASE_URL"),
            ("bitbucket", "OCHRE_BITBUCKET_API_BASE_URL"),
            ("gitcafe", "OCHRE_GITCAFE_API_BASE_URL"),
            ("cursor-origin", "OCHRE_ORIGIN_API_BASE_URL"),
            ("tanstack-source", "OCHRE_TANSTACK_API_BASE_URL"),
        ] {
            if let Ok(v) = std::env::var(var)
                && !v.trim().is_empty()
            {
                map.insert(kind, v.trim().trim_end_matches('/').to_owned());
            }
        }
        Self(map)
    }

    pub fn get(&self, kind: ForgeKind) -> Option<&str> {
        self.0.get(kind.key()).map(String::as_str)
    }
}

/// Feature flags (`OCHRE_FEATURE_FLAGS=tanstack_source,...`, T3's `T3CODE_FEATURE_FLAGS`).
pub fn feature_flag(name: &str) -> bool {
    std::env::var("OCHRE_FEATURE_FLAGS")
        .unwrap_or_default()
        .split(',')
        .any(|f| f.trim().eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_access_token_wins_over_an_api_token_and_unsafe_values_are_unset() {
        let c = Creds {
            bitbucket_access_token: "abc".into(),
            bitbucket_email: "a@b".into(),
            bitbucket_api_token: "t".into(),
            ..Default::default()
        };
        assert_eq!(
            c.bitbucket(),
            Some(BitbucketCredential::AccessToken("abc".into()))
        );
        let c = Creds {
            bitbucket_access_token: "has space".into(),
            bitbucket_email: "a@b".into(),
            bitbucket_api_token: "t".into(),
            ..Default::default()
        };
        assert!(matches!(
            c.bitbucket(),
            Some(BitbucketCredential::ApiToken { .. })
        ));
        assert_eq!(Creds::default().bitbucket(), None);
        assert_eq!(
            format!(
                "{:?}",
                Creds {
                    gitcafe_token: "secret".into(),
                    ..Default::default()
                }
            ),
            "Creds(..)"
        );
    }
}
