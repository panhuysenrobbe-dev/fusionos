        Theme::Dark => match token {
            Token::Bg => rgb(BG_SYSTEM),
            Token::BgElevated => rgb(GROUPED_CELL),
            Token::Surface => rgb(GROUPED_CELL),
            Token::SurfaceRaised => 0x002C_2C2E,
            Token::TextPrimary => rgb(TEXT_PRIMARY),
            Token::TextSecondary | Token::TextTertiary => rgb(TEXT_SECONDARY),
            Token::Border => 0x0038_383A,