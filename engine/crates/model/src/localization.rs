//! Shared localization selections for DAIA installation.

/// User-selected localization settings for the installed appliance.
///
/// Values are identifiers rather than presentation labels. Availability and
/// platform-specific validation are handled separately.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalizationConfiguration {
    language: String,
    country: String,
    locale: String,
    keyboard_layout: String,
    timezone: Option<String>,
}

impl LocalizationConfiguration {
    /// Creates localization selections without assuming a platform or region.
    #[must_use]
    pub fn new(
        language: impl Into<String>,
        country: impl Into<String>,
        locale: impl Into<String>,
        keyboard_layout: impl Into<String>,
    ) -> Self {
        Self {
            language: language.into(),
            country: country.into(),
            locale: locale.into(),
            keyboard_layout: keyboard_layout.into(),
            timezone: None,
        }
    }

    /// Attaches a syntactically valid timezone identifier.
    ///
    /// The installer must independently verify availability
    /// against its trusted timezone database before use.
    ///
    /// # Errors
    ///
    /// Returns an error for unsafe or malformed identifiers.
    pub fn with_timezone(
        mut self,
        timezone: impl Into<String>,
    ) -> Result<Self, &'static str> {
        let timezone = timezone.into();

        if timezone.is_empty()
            || timezone.len() > 255
            || timezone.split('/').any(|part| {
                part.is_empty()
                    || part == "."
                    || part == ".."
                    || part.starts_with('-')
                    || !part.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric()
                            || matches!(byte, b'_' | b'-' | b'+')
                    })
            })
        {
            return Err("invalid timezone identifier");
        }

        self.timezone = Some(timezone);
        Ok(self)
    }

    /// Returns the selected timezone, when supplied.
    #[must_use]
    pub fn timezone(&self) -> Option<&str> {
        self.timezone.as_deref()
    }

    #[must_use]
    pub fn language(&self) -> &str {
        &self.language
    }

    #[must_use]
    pub fn country(&self) -> &str {
        &self.country
    }

    #[must_use]
    pub fn locale(&self) -> &str {
        &self.locale
    }

    #[must_use]
    pub fn keyboard_layout(&self) -> &str {
        &self.keyboard_layout
    }
}

#[cfg(test)]
mod tests {
    use super::LocalizationConfiguration;

    #[test]
    fn timezone_defaults_to_unselected() {
        let config = LocalizationConfiguration::new(
            "en", "IN", "en_IN.UTF-8", "us",
        );
        assert_eq!(config.timezone(), None);
    }

    #[test]
    fn timezone_preserves_other_localization_choices() {
        let config = LocalizationConfiguration::new(
            "en", "IN", "en_IN.UTF-8", "us",
        )
        .with_timezone("Asia/Kolkata")
        .expect("valid timezone");

        assert_eq!(config.timezone(), Some("Asia/Kolkata"));
        assert_eq!(config.language(), "en");
        assert_eq!(config.country(), "IN");
        assert_eq!(config.locale(), "en_IN.UTF-8");
        assert_eq!(config.keyboard_layout(), "us");
    }

    #[test]
    fn accepts_international_timezone_identifiers() {
        for zone in [
            "Asia/Kolkata",
            "Asia/Tokyo",
            "Europe/London",
            "America/New_York",
            "America/Argentina/Buenos_Aires",
            "Australia/Sydney",
            "Africa/Nairobi",
            "Pacific/Auckland",
            "Etc/UTC",
            "Etc/GMT+5",
            "UTC",
        ] {
            let config = LocalizationConfiguration::new(
                "en", "IN", "en_IN.UTF-8", "us",
            )
            .with_timezone(zone)
            .expect("valid timezone identifier");

            assert_eq!(config.timezone(), Some(zone));
        }
    }

    #[test]
    fn rejects_unsafe_timezone_identifiers() {
        for zone in [
            "",
            ".",
            "..",
            "/etc/passwd",
            "../UTC",
            "Asia/../UTC",
            "Asia//Kolkata",
            "Asia/",
            "Asia/Kolkata\n",
            "Asia/Kolkata\0",
            "Asia\\Kolkata",
            "Asia/Kolkata;id",
            "Asia/Kolkata UTC",
            "-UTC",
        ] {
            let config = LocalizationConfiguration::new(
                "en", "IN", "en_IN.UTF-8", "us",
            );

            assert!(
                config.with_timezone(zone).is_err(),
                "unsafe timezone accepted: {zone:?}"
            );
        }
    }

    #[test]
    fn rejects_oversized_timezone_identifier() {
        let config = LocalizationConfiguration::new(
            "en", "IN", "en_IN.UTF-8", "us",
        );

        assert!(config.with_timezone("A".repeat(256)).is_err());
    }

    #[test]
    fn timezone_can_be_changed_independently() {
        let config = LocalizationConfiguration::new(
            "en", "IN", "en_IN.UTF-8", "us",
        )
        .with_timezone("Asia/Kolkata")
        .expect("first timezone")
        .with_timezone("Europe/London")
        .expect("replacement timezone");

        assert_eq!(config.timezone(), Some("Europe/London"));
        assert_eq!(config.country(), "IN");
    }

    #[test]
    fn preserves_independent_localization_selections() {
        let config = LocalizationConfiguration::new("fr", "CA", "fr_CA.UTF-8", "ca");

        assert_eq!(config.language(), "fr");
        assert_eq!(config.country(), "CA");
        assert_eq!(config.locale(), "fr_CA.UTF-8");
        assert_eq!(config.keyboard_layout(), "ca");
    }

    #[test]
    fn accepts_other_language_and_keyboard_combinations() {
        let config = LocalizationConfiguration::new("ja", "JP", "ja_JP.UTF-8", "jp");

        assert_eq!(config.language(), "ja");
        assert_eq!(config.keyboard_layout(), "jp");
    }
}
