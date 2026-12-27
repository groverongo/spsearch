#[derive(Clone, Debug, PartialEq)]
pub struct Tag {
    /// Identifies the tag; items refer to it by this name.
    pub name: String,
    pub description: String,
    pub color: Color,
}

/// Red, green, blue and alpha, from the highest byte to the lowest.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color(pub u32);

impl Color {
    /// An opaque color, such as `0xff0000` for red.
    pub fn from_rgb(rgb: u32) -> Self {
        Self(rgb << u8::BITS | u32::from(u8::MAX))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_without_alpha_are_opaque() {
        assert_eq!(Color::from_rgb(0x010203), Color(0x010203ff));
    }
}
