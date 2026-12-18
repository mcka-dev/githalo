use std::fmt;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum WindowKind {
    LogGraph,
    Main,
    Compare,
    Index,
}

impl WindowKind {
    pub fn key(self) -> &'static str {
        match self {
            Self::LogGraph => "log_graph",
            Self::Main => "main",
            Self::Compare => "compare",
            Self::Index => "index",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "log_graph" => Some(Self::LogGraph),
            "main" => Some(Self::Main),
            "compare" => Some(Self::Compare),
            "index" => Some(Self::Index),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WindowMode {
    Windowed,
    Maximized,
    Fullscreen,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WindowPlacement {
    pub mode: WindowMode,
    pub display: Option<u128>,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl WindowPlacement {
    pub fn parse(value: &str) -> Option<Self> {
        let mut fields = value.split(',');
        let mode = match fields.next()? {
            "windowed" => WindowMode::Windowed,
            "maximized" => WindowMode::Maximized,
            "fullscreen" => WindowMode::Fullscreen,
            _ => return None,
        };
        let display = match fields.next()? {
            "" => None,
            uuid => Some(u128::from_str_radix(uuid, 16).ok()?),
        };
        let placement = Self {
            mode,
            display,
            x: fields.next()?.parse().ok()?,
            y: fields.next()?.parse().ok()?,
            width: fields.next()?.parse().ok()?,
            height: fields.next()?.parse().ok()?,
        };
        (placement.width > 0 && placement.height > 0 && fields.next().is_none())
            .then_some(placement)
    }
}

impl fmt::Display for WindowPlacement {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mode = match self.mode {
            WindowMode::Windowed => "windowed",
            WindowMode::Maximized => "maximized",
            WindowMode::Fullscreen => "fullscreen",
        };
        write!(formatter, "{mode},")?;
        if let Some(display) = self.display {
            write!(formatter, "{display:032x}")?;
        }
        write!(
            formatter,
            ",{},{},{},{}",
            self.x, self.y, self.width, self.height
        )
    }
}
