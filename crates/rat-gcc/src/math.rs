//! Integer powers by squaring, independent of the host floating point library.
pub(crate) fn powi(mut base: f64, exponent: i32) -> f64 {
    let mut power = exponent.unsigned_abs();
    let mut result = 1.0;
    while power != 0 {
        if power & 1 != 0 {
            result *= base;
        }
        power >>= 1;
        if power != 0 {
            base *= base;
        }
    }
    if exponent < 0 { 1.0 / result } else { result }
}
