//! The messages the form code reports, in English.

pub const BAD_NUMBER: &str = "Enter a number.";
pub const BAD_DATE: &str = "Enter a date.";
pub const BAD_FORMAT: &str = "The value does not fit the format.";

pub fn out_of_range(min: &str, max: &str) -> String {
    format!("Enter a value from {min} to {max}.")
}

pub fn at_least(min: &str) -> String {
    format!("Enter a value of at least {min}.")
}

pub fn at_most(max: &str) -> String {
    format!("Enter a value of at most {max}.")
}

pub const NO_FONT: &str = "No font can draw this text. Choose another font.";
pub const DYNAMIC_XFA: &str = "This is a dynamic XFA form. Lazy PDF cannot fill it.";

pub const NOT_A_FIELD: &str = "This field is not part of the form.";
