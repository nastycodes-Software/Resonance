#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Route {
    #[default]
    Friends,
    Groups,
    Messages,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsPage {
    #[default]
    Account,
    Devices,
    General,
    Appearance,
    Data,
    About,
}

impl SettingsPage {
    pub const ALL: [Self; 6] = [
        Self::Account,
        Self::Devices,
        Self::General,
        Self::Appearance,
        Self::Data,
        Self::About,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Account => "Account",
            Self::Devices => "Devices",
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Data => "Data & privacy",
            Self::About => "About",
        }
    }
}
