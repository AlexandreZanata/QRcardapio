//! Pure domain types for ephemeral courier location using integer microdegrees (ADR-020).

use crate::error::{AppError, AppResult};

pub const MIN_LATITUDE_E6: i64 = -90_000_000;
pub const MAX_LATITUDE_E6: i64 = 90_000_000;
pub const MIN_LONGITUDE_E6: i64 = -180_000_000;
pub const MAX_LONGITUDE_E6: i64 = 180_000_000;
pub const MAX_ACCURACY_M: i64 = 50_000;

/// Short expiry window (seconds) after which an unrefreshed position is evicted.
pub const LOCATION_TTL_SECS: i64 = 300;
/// Bounded in-memory entry cap to protect 1-GB VPS RAM.
pub const MAX_STORED_LOCATIONS: usize = 5_000;

/// Geographic coordinates encoded strictly as integer microdegrees (degrees * 1_000_000).
/// Never uses floating-point arithmetic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CourierCoordinates {
    pub latitude_e6: i32,
    pub longitude_e6: i32,
    pub accuracy_m: u32,
}

impl CourierCoordinates {
    pub fn from_ints(latitude_e6: i64, longitude_e6: i64, accuracy_m: i64) -> AppResult<Self> {
        if !(MIN_LATITUDE_E6..=MAX_LATITUDE_E6).contains(&latitude_e6)
            || !(MIN_LONGITUDE_E6..=MAX_LONGITUDE_E6).contains(&longitude_e6)
            || !(0..=MAX_ACCURACY_M).contains(&accuracy_m)
        {
            return Err(AppError::Validation(
                "courier_location.error.invalid_coordinates",
            ));
        }
        let lat = i32::try_from(latitude_e6)
            .map_err(|_| AppError::Validation("courier_location.error.invalid_coordinates"))?;
        let lon = i32::try_from(longitude_e6)
            .map_err(|_| AppError::Validation("courier_location.error.invalid_coordinates"))?;
        let acc = u32::try_from(accuracy_m)
            .map_err(|_| AppError::Validation("courier_location.error.invalid_coordinates"))?;
        Ok(Self {
            latitude_e6: lat,
            longitude_e6: lon,
            accuracy_m: acc,
        })
    }

    /// Formats integer microdegrees as a fixed 6-decimal string without floating point.
    pub fn format_decimal_e6(value: i32) -> String {
        let sign = if value < 0 { "-" } else { "" };
        let abs = i64::from(value).abs();
        let whole = abs / 1_000_000;
        let frac = abs % 1_000_000;
        format!("{sign}{whole}.{frac:06}")
    }

    /// Rounds integer microdegrees to the nearest 0.001 degree (~110 m) without floating point.
    pub fn round_e6_to_100m(value: i32) -> i32 {
        let v = i64::from(value);
        let rounded = if v >= 0 {
            ((v + 500) / 1_000) * 1_000
        } else {
            ((v - 500) / 1_000) * 1_000
        };
        rounded as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_integer_microdegree_bounds() {
        let ok = CourierCoordinates::from_ints(-23_550_520, -46_633_308, 12).unwrap();
        assert_eq!(ok.latitude_e6, -23_550_520);
        assert_eq!(ok.longitude_e6, -46_633_308);
        assert_eq!(ok.accuracy_m, 12);
        assert_eq!(
            CourierCoordinates::format_decimal_e6(ok.latitude_e6),
            "-23.550520"
        );
        assert_eq!(CourierCoordinates::format_decimal_e6(500), "0.000500");

        assert!(CourierCoordinates::from_ints(90_000_001, 0, 10).is_err());
        assert!(CourierCoordinates::from_ints(-90_000_001, 0, 10).is_err());
        assert!(CourierCoordinates::from_ints(0, 180_000_001, 10).is_err());
        assert!(CourierCoordinates::from_ints(0, -180_000_001, 10).is_err());
        assert!(CourierCoordinates::from_ints(0, 0, -1).is_err());
        assert!(CourierCoordinates::from_ints(0, 0, 50_001).is_err());
    }

    #[test]
    fn rounds_microdegrees_to_about_100m_without_floats() {
        assert_eq!(
            CourierCoordinates::round_e6_to_100m(-23_561_414),
            -23_561_000
        );
        assert_eq!(
            CourierCoordinates::round_e6_to_100m(-23_561_500),
            -23_562_000
        );
        assert_eq!(
            CourierCoordinates::round_e6_to_100m(-46_655_881),
            -46_656_000
        );
        assert_eq!(CourierCoordinates::round_e6_to_100m(12_345_500), 12_346_000);
        assert_eq!(CourierCoordinates::round_e6_to_100m(0), 0);
        assert_eq!(CourierCoordinates::round_e6_to_100m(90_000_000), 90_000_000);
        assert_eq!(
            CourierCoordinates::round_e6_to_100m(-180_000_000),
            -180_000_000
        );
    }
}
