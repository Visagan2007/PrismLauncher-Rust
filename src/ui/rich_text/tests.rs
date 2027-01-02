use super::parser::{decode_html_entities, extract_clean_url, parse};
use super::*;
use super::style::Alignment;


    #[test]
    fn parses_cobblemon_html_description() {
        let snippet = r#"<p><center><a title="https://cobblemon.com" href="https://cobblemon.com"><img src="https://gitlab.com/cable-mc/cobblemon-assets/-/raw/master/graphics/aerodactyl_banner.png" alt=""/></a></center></p>
<p><center><span><strong><font size="5">The Official Modpack of the Cobblemon Mod </font></strong><em>for Fabric</em></span></center></p>
<center><iframe width="560" height="315" src="https://www.youtube.com/embed/nKokFJ1Nn2E?si=2FaoRtpvdoCCdMJU" title="YouTube video player" frameborder="0"></iframe></center>"#;

        let blocks = parse(snippet);
        assert!(!blocks.is_empty());
        assert!(blocks.iter().any(|b| matches!(b, Block::Image { .. })));
        assert!(blocks.iter().any(|b| matches!(b, Block::Video { .. })));
    }

    #[test]
    fn ftb_multiline_image_alt_text_preserves_adjacent_blocks() {
        let blocks = parse("![Logo](https://example.org/logo.png)\n![Description -\nLine one.\nLine two.](https://example.org/about.png)\nAfter");
        assert_eq!(blocks.len(), 3);
        assert!(matches!(&blocks[1], Block::Image { url, alt, .. }
            if url == "https://example.org/about.png" && alt == "Description - Line one. Line two."));
        let broken = parse("![unfinished\n![Valid](https://example.org/valid.png)");
        assert!(matches!(&broken[1], Block::Image { alt, .. } if alt == "Valid"));
    }

    #[test]
    fn parses_linked_image_with_spaces() {
        let snippet = "[ ![COBBLEVERSE SERVER Apex Hosting Minecraft]( https://cdn.modrinth.com/image.webp ) ] ( https://apexhost.gg/LUMYVERSE )";
        let blocks = parse(snippet);
        assert_eq!(blocks.len(), 1);
        if let Block::Image { url, alt, link_url, .. } = &blocks[0] {
            assert_eq!(url, "https://cdn.modrinth.com/image.webp");
            assert_eq!(alt, "COBBLEVERSE SERVER Apex Hosting Minecraft");
            assert_eq!(link_url.as_deref(), Some("https://apexhost.gg/LUMYVERSE"));
        } else {
            panic!("Expected Block::Image, got {:?}", blocks[0]);
        }
    }

    #[test]
    fn linked_html_image_uses_inner_alignment_and_declared_size() {
        let blocks = parse(r#"<div align="center"><p style="text-align:right"><a title="A > B" href=https://example.invalid/home><img src=https://example.invalid/badge.png alt="A &amp; B" width=90 height=35></a></p></div>"#);
        let [Block::Image { url, alt, link_url, dimensions, alignment: Alignment::Right }] = blocks.as_slice() else {
            panic!("Expected a right-aligned linked badge, got {blocks:?}");
        };
        assert_eq!(url, "https://example.invalid/badge.png");
        assert_eq!(link_url.as_deref(), Some("https://example.invalid/home"));
        assert_eq!(alt, "A & B");
        let intrinsic = egui::vec2(200.0, 100.0);
        assert_eq!(renderer::image_display_size(intrinsic, *dimensions, 120.0), egui::vec2(90.0, 35.0));
        assert_eq!(renderer::image_display_size(intrinsic, *dimensions, 45.0), egui::vec2(45.0, 17.5));
        assert_eq!(
            renderer::image_display_size(intrinsic, ImageDimensions { width: None, height: Some(25.0) }, 120.0),
            egui::vec2(50.0, 25.0),
        );
    }

    #[test]
    fn linked_images_preserve_neighboring_text_and_badges() {
        let blocks = parse(r#"<a href="https://example.invalid"><img src="https://example.invalid/a"><img src="https://example.invalid/b">See both</a>"#);
        let [Block::Paragraph { spans, .. }] = blocks.as_slice() else {
            panic!("Expected a mixed paragraph, got {blocks:?}");
        };
        assert_eq!(spans.len(), 3);
        for span in &spans[..2] {
            assert!(matches!(span, InlineSpan::Image { link_url: Some(url), .. } if url == "https://example.invalid"));
        }
        assert!(matches!(&spans[2], InlineSpan::Link { text, .. } if text == "See both"));
    }

    #[test]
    fn container_carries_its_font_and_alignment_across_paragraphs_and_restores_parent() {
        let blocks = parse(r#"<div align="right" style="color:red;font-size:18px"><p>First</p><p>Next</p></div><p>Outside</p>"#);
        let [first, second, Block::Paragraph { alignment: Alignment::Left, spans }] = blocks.as_slice() else {
            panic!("Expected three paragraphs: {blocks:?}");
        };
        assert!(matches!(spans.as_slice(), [InlineSpan::Text(text)] if text == "Outside"));
        for block in [first, second] {
            let Block::Paragraph { alignment: Alignment::Right, spans } = block else {
                panic!("Lost container alignment: {block:?}");
            };
            assert!(matches!(spans.as_slice(), [InlineSpan::Styled { style, .. }]
                if style.color == Some(egui::Color32::RED) && style.size == Some(18.0)));
        }
    }

    #[test]
    fn provider_list_preserves_item_styles_and_following_image() {
        let blocks = parse(r#"<ul class="features"><li style="color:red">First</li><li>Second
            <i>line</i></li></ul><img src="https://example.invalid/badge.png">"#);
        let [Block::List { ordered: false, items }, Block::Image { .. }] = blocks.as_slice() else {
            panic!("Expected separate list and badge, got {blocks:?}");
        };
        assert_eq!(items.len(), 2);
        assert!(matches!(&items[0][..], [InlineSpan::Styled { text, style, .. }]
            if text == "First" && style.color == Some(egui::Color32::RED)));
        assert!(matches!(&items[1][..], [InlineSpan::Text(text), InlineSpan::Styled { style, .. }]
            if text == "Second " && style.italic));
        let numbered = parse("<OL><LI>One</LI><LI>Two</LI></OL>");
        assert!(matches!(numbered.as_slice(), [Block::List { ordered: true, items }] if items.len() == 2));
    }

    #[test]
    fn adjacent_html_paragraphs_keep_their_own_alignment() {
        let blocks = parse("<h2 align=center>Heading</h2><p align=right>First</p><p align=left>Second</p>");
        assert!(matches!(blocks.as_slice(), [
            Block::Heading { alignment: Alignment::Center, .. },
            Block::Paragraph { alignment: Alignment::Right, .. },
            Block::Paragraph { alignment: Alignment::Left, .. },
        ]));
    }

    #[test]
    fn inline_code_keeps_literal_tags_and_comments_in_mixed_content() {
        let spans = parser::parse_inline("<p>Use `<b><!-- example --></b>`<BR/>then continue.</p>");
        assert!(matches!(&spans[1], InlineSpan::Styled { text, style, .. } if text == "<b><!-- example --></b>" && style.code));
        assert!(matches!(&spans[2], InlineSpan::Text(text) if text == "\n"));
    }

    #[test]
    fn parses_multiline_curseforge_image_tag() {
        let snippet = r#"<img
src="https://media.forgecdn.net/attachments/description/
1769568/description_9898df01-55ce-402d-8497-
caa360ebaffa.png" alt="">
All the Mods 9: Expert is a rebuilt, GregTech-driven take on"#;

        let blocks = parse(snippet);
        assert_eq!(blocks.len(), 2);
        if let Block::Image { url, .. } = &blocks[0] {
            assert_eq!(url, "https://media.forgecdn.net/attachments/description/1769568/description_9898df01-55ce-402d-8497-caa360ebaffa.png");
        } else {
            panic!("Expected Block::Image");
        }
    }

    #[test]
    fn parses_zombie_invade_markdown_with_details() {
        let snippet = "丧尸围城 100 天\n## 简体中文 (Simplified Chinese)\n### 提示 ( v2.3 )\n- 项目 1\n- 项目 2\n<details>\n<summary>更新日志</summary>\n#### v2.0~2.2\n- 修复 Bug\n</details>";
        let blocks = parse(snippet);
        assert_eq!(blocks.len(), 5);
        assert!(matches!(&blocks[1], Block::Heading { level: 2, .. }));
        assert!(matches!(&blocks[2], Block::Heading { level: 3, .. }));
        assert!(matches!(&blocks[3], Block::List { ordered: false, .. }));
        if let Block::Collapsible { summary, content } = &blocks[4] {
            assert_eq!(summary, "更新日志");
            assert_eq!(content.len(), 2);
        } else {
            panic!("Expected collapsible block");
        }
    }

    #[test]
    fn parses_battlearmory_table_and_blockquote() {
        let snippet = "# 军备竞赛\n> 全新的军备竞赛模式\n\n| 模式 | 描述 |\n| :--- | :--- |\n| 单人 | 本地单人对抗 |\n| 多人 | 联机模式 |";
        let blocks = parse(snippet);
        assert_eq!(blocks.len(), 3);
        assert!(matches!(&blocks[0], Block::Heading { level: 1, .. }));
        assert!(matches!(&blocks[1], Block::Quote { .. }));
        assert!(matches!(&blocks[2], Block::Table { headers, rows } if headers.len() == 2 && rows.len() == 2));
    }

    #[test]
    fn decodes_html_entities() {
        assert_eq!(decode_html_entities("&amp;&lt;&gt;&quot;&#39;&nbsp;&copy;&eacute;"), "&<>\"' ©é");
        assert_eq!(decode_html_entities("Pok&eacute;mon"), "Pokémon");
    }

    #[test]
    fn html_styles_are_inherited_and_restored_across_nested_spans() {
        let blocks = parse(r##"<div align="right" style="color:#123456;font-size:12pt"><font face="Courier New" color="red" size="5"><b>Outer <span style="color:rgb(10,20,30);text-decoration:underline line-through;font-style:italic;background-color:#fff">Inner</span> Outer</b></font>End</div>
<p style="text-align: justify">Explanation</p>"##);
        let Block::Paragraph { spans, alignment: Alignment::Right } = &blocks[0] else {
            panic!("Expected right-aligned block");
        };
        assert_eq!(spans.len(), 4);
        let InlineSpan::Styled { text, style, .. } = &spans[1] else { panic!("Missing nested style") };
        assert_eq!(text, "Inner");
        assert!(style.bold && style.italic && style.underline && style.strike);
        assert_eq!(style.family.as_deref(), Some("Courier New"));
        assert_eq!(style.color, Some(egui::Color32::from_rgb(10, 20, 30)));
        assert_eq!(style.background, Some(egui::Color32::WHITE));
        assert!(style.size.unwrap() > 16.0);
        let InlineSpan::Styled { style: outer, .. } = &spans[2] else { panic!("Missing outer style") };
        assert!(outer.bold && !outer.italic && !outer.underline);
        assert_eq!(outer.color, Some(egui::Color32::RED));
        let InlineSpan::Styled { style: end, .. } = &spans[3] else { panic!("Missing paragraph style") };
        assert_eq!(end.size, Some(16.0));
        assert_eq!(end.color, Some(egui::Color32::from_rgb(18, 52, 86)));
        assert!(!end.bold && end.family.is_none());
        assert!(matches!(blocks[1], Block::Paragraph { alignment: Alignment::Justify, .. }));
    }

    #[test]
    fn test_parse_cobblemon_divider() {
        let snippet = r#"<p><center><span><em><img src="https://gitlab.com/cable-mc/cobblemon-assets/-/raw/master/graphics/cobblemon_divider.png?ref_type=heads" /></em></span></center></p>"#;
        let blocks = parse(snippet);
        assert_eq!(blocks.len(), 1);
        assert!(matches!(&blocks[0], Block::Image { .. }), "Expected Block::Image, got {:?}", blocks[0]);
    }

    #[test]
    fn parses_cobbleverse_apex_linked_image() {
        let snippet = "[![COBBLEVERSE SERVER Apex Hosting Minecraft](https://cdn.modrinth.com/data/cached_images/666aaeb3086b1bbef81003dd533ef497c91cc24b_0.webp)](https://apexhost.gg/LUMYVERSE)";
        let blocks = parse(snippet);
        assert_eq!(blocks.len(), 1);
        if let Block::Image { url, alt, link_url, .. } = &blocks[0] {
            assert_eq!(url, "https://cdn.modrinth.com/data/cached_images/666aaeb3086b1bbef81003dd533ef497c91cc24b_0.webp");
            assert_eq!(alt, "COBBLEVERSE SERVER Apex Hosting Minecraft");
            assert_eq!(link_url.as_deref(), Some("https://apexhost.gg/LUMYVERSE"));
        } else {
            panic!("Expected Block::Image, got {:?}", blocks[0]);
        }
    }

    #[test]
    fn parses_create_astral_curseforge_html() {
        let snippet = r#"<p style="text-align:center"><a href="/linkout?remoteUrl=https%253a%252f%252fdiscord.com%252finvite%252fStW3Q5K8dJ" target="_blank" rel="nofollow">
<img src="https://media.forgecdn.net/attachments/description/123/discord.png" alt="" />
</a></p>
<p style="text-align:center">Version 2.1 is OUT after a year and a half. We hope you enjoy the QoL and features we've been cooking :)</p>
<p style="text-align:center"><a href="/linkout?remoteUrl=https%253a%252f%252fopen.spotify.com%252falbum%252f5z6NRIdWGJ6tpRC36mrxx3%253fsi%253dFTlZfvR4RYOH4SWWqvD6WA" rel="nofollow">Link to the Official OST!</a></p>
<p style="text-align:center"><em>Waking up on a planet underneath a shattered moon, you begin discovering the technology of a civilisation long past.</em></p>
<p style="text-align:center"><em>The cogwheels must turn. The planet is not your boundary: you must expand to the stars above. Automate, industrialize, revolutionize the solar system.</em></p>
<p style="text-align:center"><img src="https://media.forgecdn.net/attachments/description/123/astral_summary.png" alt="Create: Astral Summary" /></p>
<p style="text-align:center">Are you disappointed that many modpacks get to the end of progression before you can access the moon? Are their planets barren and uninspired most of the time? We're fixing that.</p>"#;

        let blocks = parse(snippet);
        assert_eq!(blocks.len(), 7);

        // 1. Linked Discord badge
        if let Block::Image { url, link_url, alignment, .. } = &blocks[0] {
            assert_eq!(url, "https://media.forgecdn.net/attachments/description/123/discord.png");
            assert_eq!(link_url.as_deref(), Some("https://discord.com/invite/StW3Q5K8dJ"));
            assert_eq!(*alignment, Alignment::Center);
        } else {
            panic!("Expected linked Discord image, got {:?}", blocks[0]);
        }

        // 2. Centered announcement text
        if let Block::Paragraph { spans, alignment } = &blocks[1] {
            assert_eq!(*alignment, Alignment::Center);
            assert_eq!(spans.len(), 1);
            if let InlineSpan::Text(t) = &spans[0] {
                assert!(t.contains("Version 2.1 is OUT"));
                assert!(!t.contains("<p"));
                assert!(!t.contains("</p>"));
            } else {
                panic!("Expected Text span, got {:?}", spans[0]);
            }
        } else {
            panic!("Expected centered paragraph, got {:?}", blocks[1]);
        }

        // 3. Centered Spotify link
        if let Block::Paragraph { spans, alignment } = &blocks[2] {
            assert_eq!(*alignment, Alignment::Center);
            assert_eq!(spans.len(), 1);
            if let InlineSpan::Link { text, url } = &spans[0] {
                assert_eq!(text, "Link to the Official OST!");
                assert_eq!(url, "https://open.spotify.com/album/5z6NRIdWGJ6tpRC36mrxx3?si=FTlZfvR4RYOH4SWWqvD6WA");
            } else {
                panic!("Expected Link span, got {:?}", spans[0]);
            }
        } else {
            panic!("Expected centered paragraph with link, got {:?}", blocks[2]);
        }

        // 4. Centered Italic 1
        if let Block::Paragraph { spans, alignment } = &blocks[3] {
            assert_eq!(*alignment, Alignment::Center);
            if let InlineSpan::Styled { text: t, style, .. } = &spans[0] {
                assert!(style.italic);
                assert!(t.contains("Waking up on a planet"));
            } else {
                panic!("Expected Italic span, got {:?}", spans[0]);
            }
        } else {
            panic!("Expected centered paragraph, got {:?}", blocks[3]);
        }

        // 5. Centered Italic 2
        if let Block::Paragraph { spans, alignment } = &blocks[4] {
            assert_eq!(*alignment, Alignment::Center);
            if let InlineSpan::Styled { text: t, style, .. } = &spans[0] {
                assert!(style.italic);
                assert!(t.contains("The cogwheels must turn"));
            } else {
                panic!("Expected Italic span, got {:?}", spans[0]);
            }
        } else {
            panic!("Expected centered paragraph, got {:?}", blocks[4]);
        }

        // 6. Centered Summary Banner
        if let Block::Image { url, alt, alignment, link_url, .. } = &blocks[5] {
            assert_eq!(url, "https://media.forgecdn.net/attachments/description/123/astral_summary.png");
            assert_eq!(alt, "Create: Astral Summary");
            assert_eq!(*alignment, Alignment::Center);
            assert!(link_url.is_none());
        } else {
            panic!("Expected centered banner image, got {:?}", blocks[5]);
        }

        // 7. Centered question paragraph
        if let Block::Paragraph { spans, alignment } = &blocks[6] {
            assert_eq!(*alignment, Alignment::Center);
            if let InlineSpan::Text(t) = &spans[0] {
                assert!(t.contains("Are you disappointed"));
                assert!(!t.contains("<p"));
                assert!(!t.contains("</p>"));
            } else {
                panic!("Expected Text span, got {:?}", spans[0]);
            }
        } else {
            panic!("Expected centered paragraph, got {:?}", blocks[6]);
        }
    }

    #[test]
    fn decodes_curseforge_linkout_url() {
        let url1 = "/linkout?remoteUrl=https%253a%252f%252fdiscord.com%252finvite%252fStW3Q5K8dJ";
        assert_eq!(
            extract_clean_url(url1.to_owned()),
            Some("https://discord.com/invite/StW3Q5K8dJ".to_owned())
        );

        let url2 = "https://curseforge.com/linkout?remoteUrl=https%3A%2F%2Fgithub.com%2Ffoo%2Fbar&other=1";
        assert_eq!(
            extract_clean_url(url2.to_owned()),
            Some("https://github.com/foo/bar".to_owned())
        );
    }

    #[test]
    fn parses_user_spotify_link_snippet() {
        let snippet = r#"<a href="/linkout?remoteUrl=https%253a%252f%252fopen.spotify.com%252falbum%252f5z6NRIdWGJ6tpRC36mrxx3%253fsi%253dFTIZfVr4RYOH4SWWqvD6WA" rel="nofollow">Link to the Official OST!</a>"#;
        let blocks = parse(snippet);
        assert_eq!(blocks.len(), 1);
        if let Block::Paragraph { spans, .. } = &blocks[0] {
            assert_eq!(spans.len(), 1);
            if let InlineSpan::Link { text, url } = &spans[0] {
                assert_eq!(text, "Link to the Official OST!");
                assert_eq!(url, "https://open.spotify.com/album/5z6NRIdWGJ6tpRC36mrxx3?si=FTIZfVr4RYOH4SWWqvD6WA");
            } else {
                panic!("Expected Link span, got {:?}", spans[0]);
            }
        } else {
            panic!("Expected paragraph, got {:?}", blocks[0]);
        }
    }

    #[test]
    fn parses_user_spotify_link_with_centered_p_and_spaces() {
        let snippet = r#"<p style="text-align:center"> <a href="/linkout?remoteUrl=https%253a%252f%252fopen.spotify.com%252falbum%252f5z6NRIdWGJ6tpRC36mrxx3%253fsi%253dFTIZfVr4RYOH4SWWqvD6WA" rel="nofollow">Link to the Official OST!</a> </p>"#;
        let blocks = parse(snippet);
        assert_eq!(blocks.len(), 1);
        if let Block::Paragraph { spans, alignment } = &blocks[0] {
            assert_eq!(*alignment, Alignment::Center);
            let link = spans.iter().find(|s| matches!(s, InlineSpan::Link { .. }));
            assert!(link.is_some(), "Expected Link span in {:?}", spans);
            if let Some(InlineSpan::Link { text, url }) = link {
                assert_eq!(text, "Link to the Official OST!");
                assert_eq!(url, "https://open.spotify.com/album/5z6NRIdWGJ6tpRC36mrxx3?si=FTIZfVr4RYOH4SWWqvD6WA");
            }
        } else {
            panic!("Expected centered paragraph, got {:?}", blocks[0]);
        }
    }

    #[test]
    fn parses_create_astral_real_line_6_spotify() {
        let snippet = r#"<p style="text-align:center"><span style="font-size:14px;color:#000"><strong><span style="font-size:18px"><a href="/linkout?remoteUrl=https%253a%252f%252fopen.spotify.com%252falbum%252f5z6NRIdWGJ6tpRC36mrxx3%253fsi%253dFTIZfVr4RYOH4SWWqvD6WA" rel="nofollow"><span style="color:#36f">Link to the Official OST!</span></a></span></strong></span></p>"#;
        let blocks = parse(snippet);
        assert_eq!(blocks.len(), 1);
        if let Block::Paragraph { spans, alignment } = &blocks[0] {
            assert_eq!(*alignment, Alignment::Center);
            assert_eq!(spans.len(), 1);
            if let InlineSpan::Styled { text, url: Some(url), style } = &spans[0] {
                assert_eq!(style.size, Some(18.0));
                assert_eq!(style.color, Some(egui::Color32::from_rgb(51, 102, 255)));
                assert!(style.bold);
                assert_eq!(text, "Link to the Official OST!");
                assert_eq!(url, "https://open.spotify.com/album/5z6NRIdWGJ6tpRC36mrxx3?si=FTIZfVr4RYOH4SWWqvD6WA");
            } else {
                panic!("Expected Link span, got {:?}", spans[0]);
            }
        } else {
            panic!("Expected paragraph, got {:?}", blocks[0]);
        }
    }

    #[test]
    fn parses_entire_create_astral_curseforge_html() {
        let path = std::path::Path::new("create_astral_desc.html");
        if let Ok(content) = std::fs::read_to_string(path) {
            let blocks = parse(&content);
            assert!(!blocks.is_empty());
            let has_spotify_link = blocks.iter().any(|b| {
                if let Block::Paragraph { spans, .. } = b {
                    spans.iter().any(|s| match s {
                        InlineSpan::Link { text, .. } | InlineSpan::Styled { text, url: Some(_), .. } => text.contains("Official OST"),
                        _ => false,
                    })
                } else {
                    false
                }
            });
            assert!(has_spotify_link, "Expected Spotify link in parsed blocks of Create: Astral");
        }
    }

    #[test]
    fn parses_multiline_a_tag_with_newline_after_tag_name() {
        let snippet = "<a\nhref=\"/linkout?remoteUrl=https%253a%252f%252fopen.spotify.com%252falbum%252f5z6NRIdWGJ6tpRC36mrxx3%253fsi%253dFTIZfVr4RYOH4SWWqvD6WA\" rel=\"nofollow\">\nLink to the Official OST!</a>";
        let blocks = parse(snippet);
        assert_eq!(blocks.len(), 1);
        if let Block::Paragraph { spans, .. } = &blocks[0] {
            let link = spans.iter().find(|s| matches!(s, InlineSpan::Link { .. }));
            assert!(link.is_some(), "Expected Link span, got {:?}", spans);
            if let Some(InlineSpan::Link { text, url }) = link {
                assert!(text.contains("Link to the Official OST!"));
                assert_eq!(url, "https://open.spotify.com/album/5z6NRIdWGJ6tpRC36mrxx3?si=FTIZfVr4RYOH4SWWqvD6WA");
            }
        } else {
            panic!("Expected paragraph, got {:?}", blocks[0]);
        }
    }

    #[test]
    fn lru_image_cache_bounds_at_capacity_and_evicts_lru() {
        assert_eq!(MAX_RICH_TEXT_IMAGES, 128);
        let mut cache = LruImageCache::default();

        for i in 0..MAX_RICH_TEXT_IMAGES {
            cache.insert(format!("https://example.invalid/{i}.png"), ImageStatus::Failed);
        }
        assert_eq!(cache.len(), MAX_RICH_TEXT_IMAGES);

        // Touch index 0 so indices 1..=32 become the 32 oldest untouched entries.
        assert!(matches!(
            cache.get("https://example.invalid/0.png"),
            Some(ImageStatus::Failed)
        ));

        for i in MAX_RICH_TEXT_IMAGES..160 {
            cache.insert(format!("https://example.invalid/{i}.png"), ImageStatus::Failed);
            assert!(cache.len() <= MAX_RICH_TEXT_IMAGES);
        }

        assert_eq!(cache.len(), MAX_RICH_TEXT_IMAGES);
        assert!(cache.get("https://example.invalid/0.png").is_some());
        for evicted in 1..=32 {
            assert!(
                cache.get(&format!("https://example.invalid/{evicted}.png")).is_none(),
                "url {evicted} should have been evicted"
            );
        }
        for kept in 33..160 {
            assert!(
                cache.get(&format!("https://example.invalid/{kept}.png")).is_some(),
                "url {kept} should remain cached"
            );
        }
    }

    #[test]
    fn rich_text_image_cache_evicts_by_texture_bytes() {
        let ctx = egui::Context::default();
        let texture = ctx.load_texture(
            "budget fixture",
            egui::ColorImage::new([1024, 1024], egui::Color32::BLACK),
            egui::TextureOptions::LINEAR,
        );
        let image_count = MAX_RICH_TEXT_IMAGE_BYTES / texture.byte_size();
        assert!(image_count < MAX_RICH_TEXT_IMAGES);
        let mut cache = LruImageCache::default();
        for index in 0..=image_count {
            cache.insert(index.to_string(), ImageStatus::Ready(texture.clone()));
        }
        assert_eq!(cache.bytes, MAX_RICH_TEXT_IMAGE_BYTES);
        assert_eq!(cache.len(), image_count);
        assert!(cache.get("0").is_none());
        assert!(matches!(cache.get("1"), Some(ImageStatus::Ready(_))));
        cache.insert("1".to_owned(), ImageStatus::Failed);
        assert_eq!(cache.bytes, MAX_RICH_TEXT_IMAGE_BYTES - texture.byte_size());
    }

    #[test]
    fn failed_image_is_cached_only_until_its_retry_deadline() {
        let url = "https://example.invalid/badge.png";
        let now = Instant::now();
        let mut cache = LruImageCache::default();
        cache.insert_at(url.to_owned(), ImageStatus::Failed, now);
        assert!(matches!(cache.get_at(url, now), Some(ImageStatus::Failed)));
        assert!(matches!(
            cache.get_at(url, now + FAILED_IMAGE_RETRY - Duration::from_millis(1)),
            Some(ImageStatus::Failed)
        ));
        assert!(cache.get_at(url, now + FAILED_IMAGE_RETRY).is_none());
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn worker_slot_guard_enforces_max_workers_and_releases_on_drop() {
        assert_eq!(MAX_IMAGE_WORKERS, 6);
        // Other tests can render rich text and hold production slots concurrently.
        let active = AtomicUsize::new(0);
        let mut guards = Vec::new();
        for _ in 0..MAX_IMAGE_WORKERS {
            let guard = try_acquire_worker_slot(&active).expect("slot should be available");
            guards.push(guard);
        }
        assert!(
            try_acquire_worker_slot(&active).is_none(),
            "7th worker acquisition must fail while 6 are active"
        );

        drop(guards.pop());
        let replacement = try_acquire_worker_slot(&active);
        assert!(
            replacement.is_some(),
            "dropping one guard must free a worker slot"
        );
        assert!(try_acquire_worker_slot(&active).is_none());
        drop(replacement);
        drop(guards);
        assert_eq!(active.load(Ordering::Acquire), 0);
    }

    #[test]
    fn svg_badge_text_rasterizes_with_system_fonts() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="24">
            <rect width="120" height="24" fill="#555555"/>
            <text x="60" y="16" fill="#ffffff" font-family="Verdana,Geneva,DejaVu Sans,sans-serif" font-size="12" text-anchor="middle">Modrinth</text>
        </svg>"##;
        let img = rasterize_svg_image(svg, MAX_IMAGE_SIDE).expect("SVG badge should rasterize");
        assert_eq!(img.size, [120, 24]);
        let white_ish = img
            .pixels
            .iter()
            .filter(|px| px.r() > 200 && px.g() > 200 && px.b() > 200)
            .count();
        assert!(
            white_ish > 20,
            "SVG text glyphs should paint bright pixels over the dark background (got {white_ish})"
        );
    }

    #[test]
    fn portrait_svg_is_scaled_to_fit_the_same_texture_limit_as_a_banner() {
        let portrait = br#"<svg xmlns="http://www.w3.org/2000/svg" width="160" height="1600">
            <rect width="160" height="1600" fill="red"/>
        </svg>"#;
        let banner = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1600" height="160">
            <rect width="1600" height="160" fill="red"/>
        </svg>"#;
        assert_eq!(rasterize_svg_image(portrait, MAX_IMAGE_SIDE).unwrap().size, [120, 1200]);
        assert_eq!(rasterize_svg_image(banner, MAX_IMAGE_SIDE).unwrap().size, [1200, 120]);
    }

    #[test]
    fn raster_decode_scales_a_portrait_to_the_renderers_texture_limit() {
        let image = image::RgbaImage::from_pixel(24, 192, image::Rgba([255, 0, 0, 255]));
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        let texture = decode_raster_image(bytes.get_ref(), 64).unwrap();
        assert_eq!(texture.size, [8, 64]);
        assert_eq!(texture.pixels[0], egui::Color32::RED);
    }

    #[test]
    fn consecutive_badge_images_wrap_horizontally_in_rich_text() {
        let url_a = "https://example.invalid/test-badge-a.svg";
        let url_b = "https://example.invalid/test-badge-b.svg";
        let md = format!("[![One]({url_a})](https://example.invalid/1)\n\
                          [![Two]({url_b})](https://example.invalid/2)");
        let blocks = parse(&md);
        assert_eq!(blocks.len(), 2);

        let ctx = egui::Context::default();
        let img = egui::ColorImage::new([100, 20], egui::Color32::from_rgb(80, 140, 200));
        let tex_a = ctx.load_texture(url_a, img.clone(), egui::TextureOptions::LINEAR);
        let tex_b = ctx.load_texture(url_b, img, egui::TextureOptions::LINEAR);
        {
            let mut cache = image_cache().lock().unwrap();
            cache.insert(url_a.to_owned(), ImageStatus::Ready(tex_a.clone()));
            cache.insert(url_b.to_owned(), ImageStatus::Ready(tex_b.clone()));
        }

        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0, 200.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render(ui, &md);
                });
            },
        );
        let mut badge_rects = Vec::new();
        for clipped in &out.shapes {
            fn visit(
                shape: &egui::Shape,
                ids: (egui::TextureId, egui::TextureId),
                rects: &mut Vec<egui::Rect>,
            ) {
                match shape {
                    egui::Shape::Rect(r)
                        if r.fill_texture_id() == ids.0 || r.fill_texture_id() == ids.1 =>
                    {
                        rects.push(r.rect);
                    }
                    egui::Shape::Mesh(m)
                        if m.texture_id == ids.0 || m.texture_id == ids.1 =>
                    {
                        if let Some(xs) = m.vertices.iter().map(|v| v.pos.x).reduce(f32::min)
                            && let Some(ys) = m.vertices.iter().map(|v| v.pos.y).reduce(f32::min)
                            && let Some(xe) = m.vertices.iter().map(|v| v.pos.x).reduce(f32::max)
                            && let Some(ye) = m.vertices.iter().map(|v| v.pos.y).reduce(f32::max)
                        {
                            rects.push(egui::Rect::from_min_max(egui::pos2(xs, ys), egui::pos2(xe, ye)));
                        }
                    }
                    egui::Shape::Vec(v) => v.iter().for_each(|s| visit(s, ids, rects)),
                    _ => {}
                }
            }
            visit(&clipped.shape, (tex_a.id(), tex_b.id()), &mut badge_rects);
        }
        {
            let mut cache = image_cache().lock().unwrap();
            cache.remove(url_a);
            cache.remove(url_b);
        }
        assert!(badge_rects.len() >= 2, "expected 2 rendered badge meshes, got {badge_rects:?}");
        assert!(
            (badge_rects[0].min.y - badge_rects[1].min.y).abs() < 2.0
                && badge_rects[1].min.x > badge_rects[0].max.x,
            "consecutive badges should sit side-by-side on the same horizontal row, got {badge_rects:?}"
        );
    }

    #[test]
    fn rasterize_svg_image_preserves_premultiplied_alpha() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8" viewBox="0 0 8 8">
            <rect width="8" height="8" fill="rgb(200, 100, 50)" fill-opacity="0.5"/>
        </svg>"#;
        let image = rasterize_svg_image(svg, 64).expect("svg rasterization should succeed");
        assert_eq!(image.size, [8, 8]);
        let pixel = image.pixels[0];
        // tiny-skia outputs premultiplied RGBA (~[100, 50, 25, 128]); Color32 stores premultiplied RGBA.
        // Using from_rgba_unmultiplied would double-premultiply RGB channels down to ~[50, 25, 13, 128].
        assert!(
            (pixel.r() as i16 - 100).abs() <= 4
                && (pixel.g() as i16 - 50).abs() <= 4
                && (pixel.b() as i16 - 25).abs() <= 4
                && (pixel.a() as i16 - 128).abs() <= 4,
            "expected premultiplied SVG color without double-premultiplication, got {pixel:?}"
        );
    }
