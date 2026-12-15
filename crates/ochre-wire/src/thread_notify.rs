//!! The notification mode setting.

use serde::{Deserialize, Serialize};

/// T3's `notificationMode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NotificationMode {
    #[default]
    Off,
    Notifications,
    Sound,
    NotificationsAndSound,
}

impl NotificationMode {
    pub const ALL: [Self; 4] = [
        Self::Off,
        Self::Notifications,
        Self::Sound,
        Self::NotificationsAndSound,
    ];

    pub fn has_sound(self) -> bool {
        matches!(self, Self::Sound | Self::NotificationsAndSound)
    }

    pub fn has_desktop_notifications(self) -> bool {
        matches!(self, Self::Notifications | Self::NotificationsAndSound)
    }
}
