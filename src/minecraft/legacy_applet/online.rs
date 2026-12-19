use std::ffi::c_void;

use anyhow::Result;
use image::{ImageEncoder, RgbaImage, imageops};
use jni::JNIEnv;
use jni::objects::{JByteArray, JObject, JString};
use jni::sys::{jint, jobject};
use reqwest::Url;

use crate::skins::{model, requests};

const FACTORY: &str = "prismrust/legacy/HttpFactory";
const HANDLER: &str = "prismrust/legacy/HttpHandler";
const IMAGE: &str = "prismrust/legacy/SkinConnection";
const STANDARD_HANDLER: &str = "sun/net/www/protocol/http/Handler";

pub(super) fn install(env: &mut JNIEnv<'_>) -> Result<()> {
    env.find_class(STANDARD_HANDLER)?;
    let loader = env
        .call_static_method(
            "java/lang/ClassLoader",
            "getSystemClassLoader",
            "()Ljava/lang/ClassLoader;",
            &[],
        )?
        .l()?;
    super::host::define(
        env,
        &loader,
        IMAGE,
        "java/net/URLConnection",
        &[],
        &[("bytes", "[B")],
        &[
            ("connect", "()V", connect as *mut c_void),
            (
                "getInputStream",
                "()Ljava/io/InputStream;",
                input_stream as *mut c_void,
            ),
            (
                "getContentType",
                "()Ljava/lang/String;",
                content_type as *mut c_void,
            ),
            ("getContentLength", "()I", content_length as *mut c_void),
        ],
        true,
    )?;
    super::host::define(
        env,
        &loader,
        HANDLER,
        "java/net/URLStreamHandler",
        &[],
        &[],
        &[
            ("getDefaultPort", "()I", default_port as *mut c_void),
            (
                "openConnection",
                "(Ljava/net/URL;)Ljava/net/URLConnection;",
                open_direct as *mut c_void,
            ),
            (
                "openConnection",
                "(Ljava/net/URL;Ljava/net/Proxy;)Ljava/net/URLConnection;",
                open_with_proxy as *mut c_void,
            ),
        ],
        false,
    )?;
    let factory = super::host::define(
        env,
        &loader,
        FACTORY,
        "java/lang/Object",
        &["java/net/URLStreamHandlerFactory"],
        &[],
        &[(
            "createURLStreamHandler",
            "(Ljava/lang/String;)Ljava/net/URLStreamHandler;",
            create_handler as *mut c_void,
        )],
        false,
    )?;
    let factory = env.new_object(factory, "()V", &[])?;
    env.call_static_method(
        "java/net/URL",
        "setURLStreamHandlerFactory",
        "(Ljava/net/URLStreamHandlerFactory;)V",
        &[(&factory).into()],
    )?;
    Ok(())
}

#[derive(Debug, PartialEq)]
enum Route {
    Skin(String),
    Cape(String),
    Join(Url),
    Standard,
}

fn route(address: &str) -> Route {
    let Ok(url) = Url::parse(address) else {
        return Route::Standard;
    };
    if url.scheme() != "http"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port_or_known_default() != Some(80)
    {
        return Route::Standard;
    }
    let username = |name: &str| {
        let name = name.strip_suffix(".png").unwrap_or(name);
        (!name.is_empty()
            && name.len() <= 24
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'))
        .then(|| name.to_owned())
    };
    let skin = |prefix| {
        url.path()
            .strip_prefix(prefix)
            .and_then(username)
            .map(Route::Skin)
    };
    let cape = |prefix| {
        url.path()
            .strip_prefix(prefix)
            .and_then(username)
            .map(Route::Cape)
    };
    match url.host_str() {
        Some("www.minecraft.net") if url.path() == "/game/joinserver.jsp" => {
            let Ok(mut destination) =
                Url::parse("https://session.minecraft.net/game/joinserver.jsp")
            else {
                return Route::Standard;
            };
            destination.set_query(url.query());
            Route::Join(destination)
        }
        Some("www.minecraft.net") if url.path() == "/cloak/get.jsp" => url
            .query_pairs()
            .find(|(key, _)| key == "user")
            .and_then(|(_, value)| username(&value))
            .map_or(Route::Standard, Route::Cape),
        Some("www.minecraft.net") => skin("/skin/").unwrap_or(Route::Standard),
        Some("s3.amazonaws.com" | "skins.minecraft.net") => skin("/MinecraftSkins/")
            .or_else(|| cape("/MinecraftCloaks/"))
            .unwrap_or(Route::Standard),
        _ => Route::Standard,
    }
}

fn classic_skin(bytes: &[u8], slim: bool) -> Result<Vec<u8>> {
    let mut image = model::decode_original_skin_bytes(bytes)?;
    // Match the legacy texture layout used by upstream's SkinFix.
    let overlay = |image: &mut RgbaImage, x, y, width, height, target_x, target_y| {
        let layer = imageops::crop_imm(image, x, y, width, height).to_image();
        imageops::overlay(image, &layer, target_x, target_y);
    };
    if image.height() > 32 {
        overlay(&mut image, 0, 32, 56, 16, 0, 16);
    }
    if slim {
        overlay(&mut image, 45, 16, 9, 16, 46, 16);
        overlay(&mut image, 49, 16, 2, 4, 50, 16);
        overlay(&mut image, 53, 20, 2, 12, 54, 20);
    }
    let image = imageops::crop_imm(&image, 0, 0, 64, 32).to_image();
    let mut output = Vec::new();
    image::codecs::png::PngEncoder::new(&mut output).write_image(
        &image,
        64,
        32,
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(output)
}

extern "system" fn default_port(_env: JNIEnv<'_>, _self: JObject<'_>) -> jint {
    80
}

extern "system" fn create_handler(
    mut env: JNIEnv<'_>,
    _self: JObject<'_>,
    protocol: JString<'_>,
) -> jobject {
    let result = (|| -> jni::errors::Result<_> {
        let protocol: String = env.get_string(&protocol)?.into();
        if protocol == "http" {
            env.new_object(HANDLER, "()V", &[])
        } else {
            Ok(JObject::null())
        }
    })();
    object_or_io_error(&mut env, result)
}

extern "system" fn open_direct(
    env: JNIEnv<'_>,
    _self: JObject<'_>,
    address: JObject<'_>,
) -> jobject {
    open(env, address, JObject::null())
}

extern "system" fn open_with_proxy(
    env: JNIEnv<'_>,
    _self: JObject<'_>,
    address: JObject<'_>,
    proxy: JObject<'_>,
) -> jobject {
    open(env, address, proxy)
}

fn open(mut env: JNIEnv<'_>, address: JObject<'_>, proxy: JObject<'_>) -> jobject {
    let result = (|| -> Result<_> {
        let address_text = JString::from(
            env.call_method(&address, "toExternalForm", "()Ljava/lang/String;", &[])?
                .l()?,
        );
        let address_text = String::from(env.get_string(&address_text)?);
        let handled = route(&address_text);
        if let Route::Skin(player) | Route::Cape(player) = &handled {
            let cape = matches!(handled, Route::Cape(_));
            if let Some((bytes, model)) = requests::legacy_player_texture(player, cape)? {
                let bytes = if cape {
                    bytes
                } else {
                    classic_skin(&bytes, model == model::SkinArmModel::Slim)?
                };
                return Ok(image_connection(&mut env, &address, &bytes)?);
            }
        }
        let url = if let Route::Join(destination) = handled {
            let destination = env.new_string(destination.as_str())?;
            env.new_object(
                "java/net/URL",
                "(Ljava/lang/String;)V",
                &[(&destination).into()],
            )?
        } else {
            // An explicit stock handler avoids recursing through this factory.
            let handler = env.new_object(STANDARD_HANDLER, "()V", &[])?;
            let text = env.new_string(address_text)?;
            env.new_object(
                "java/net/URL",
                "(Ljava/net/URL;Ljava/lang/String;Ljava/net/URLStreamHandler;)V",
                &[(&JObject::null()).into(), (&text).into(), (&handler).into()],
            )?
        };
        if proxy.is_null() {
            Ok(env
                .call_method(&url, "openConnection", "()Ljava/net/URLConnection;", &[])?
                .l()?)
        } else {
            Ok(env
                .call_method(
                    &url,
                    "openConnection",
                    "(Ljava/net/Proxy;)Ljava/net/URLConnection;",
                    &[(&proxy).into()],
                )?
                .l()?)
        }
    })();
    object_or_io_error(&mut env, result)
}

fn image_connection<'local>(
    env: &mut JNIEnv<'local>,
    address: &JObject<'_>,
    bytes: &[u8],
) -> jni::errors::Result<JObject<'local>> {
    let connection = env.new_object(IMAGE, "(Ljava/net/URL;)V", &[address.into()])?;
    let array = env.byte_array_from_slice(bytes)?;
    env.set_field(&connection, "bytes", "[B", (&array).into())?;
    Ok(connection)
}

extern "system" fn connect(mut env: JNIEnv<'_>, connection: JObject<'_>) {
    if env
        .set_field(connection, "connected", "Z", true.into())
        .is_err()
        && matches!(env.exception_check(), Ok(false))
    {
        let _ = env.throw_new("java/io/IOException", "Could not open the legacy texture");
    }
}

extern "system" fn input_stream(mut env: JNIEnv<'_>, connection: JObject<'_>) -> jobject {
    let result = (|| -> jni::errors::Result<_> {
        let array = env.get_field(&connection, "bytes", "[B")?.l()?;
        env.set_field(connection, "connected", "Z", true.into())?;
        env.new_object("java/io/ByteArrayInputStream", "([B)V", &[(&array).into()])
    })();
    object_or_io_error(&mut env, result)
}

extern "system" fn content_type(mut env: JNIEnv<'_>, _connection: JObject<'_>) -> jobject {
    let result = env.new_string("image/png").map(JObject::from);
    object_or_io_error(&mut env, result)
}

extern "system" fn content_length(mut env: JNIEnv<'_>, connection: JObject<'_>) -> jint {
    env.get_field(connection, "bytes", "[B")
        .and_then(|value| env.get_array_length(&JByteArray::from(value.l()?)))
        .unwrap_or(-1)
}

fn object_or_io_error<E>(
    env: &mut JNIEnv<'_>,
    result: std::result::Result<JObject<'_>, E>,
) -> jobject {
    match result {
        Ok(object) => object.into_raw(),
        Err(_) => {
            if matches!(env.exception_check(), Ok(false)) {
                let _ = env.throw_new(
                    "java/io/IOException",
                    "Legacy Minecraft HTTP request failed",
                );
            }
            std::ptr::null_mut()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_routes_only_rewrite_expected_http_resources() -> Result<()> {
        assert_eq!(
            route("http://www.minecraft.net/skin/Player.png"),
            Route::Skin("Player".into())
        );
        assert_eq!(
            route("http://s3.amazonaws.com/MinecraftSkins/Steve.png"),
            Route::Skin("Steve".into())
        );
        assert_eq!(
            route("http://skins.minecraft.net/MinecraftCloaks/Alex.png"),
            Route::Cape("Alex".into())
        );
        assert_eq!(
            route("http://www.minecraft.net/cloak/get.jsp?user=Alex"),
            Route::Cape("Alex".into())
        );
        assert_eq!(
            route("http://www.minecraft.net/game/joinserver.jsp?user=Local&serverId=-123"),
            Route::Join(Url::parse(
                "https://session.minecraft.net/game/joinserver.jsp?user=Local&serverId=-123"
            )?),
        );
        for url in [
            "https://www.minecraft.net/skin/Steve.png",
            "http://www.minecraft.net:81/skin/Steve.png",
            "http://www.minecraft.net.example.invalid/skin/Steve.png",
            "http://user@www.minecraft.net/skin/Steve.png",
            "http://www.minecraft.net/skin/../not-a-skin.png",
            "http://s3.amazonaws.com/unrelated.png",
        ] {
            assert_eq!(route(url), Route::Standard, "{url}");
        }
        Ok(())
    }

    #[test]
    fn legacy_skin_conversion_flattens_the_layers_and_widens_slim_sleeves() -> Result<()> {
        let mut modern = RgbaImage::new(64, 64);
        modern.put_pixel(3, 35, image::Rgba([44, 66, 99, 255]));
        modern.put_pixel(49, 16, image::Rgba([55, 11, 3, 255]));
        let mut buffer = Vec::new();
        image::codecs::png::PngEncoder::new(&mut buffer).write_image(
            &modern,
            64,
            64,
            image::ExtendedColorType::Rgba8,
        )?;
        let classic = model::decode_original_skin_bytes(&classic_skin(&buffer, true)?)?;
        assert_eq!(classic.dimensions(), (64, 32));
        assert_eq!(classic.get_pixel(3, 19), modern.get_pixel(3, 35));
        assert_eq!(classic.get_pixel(51, 16), modern.get_pixel(49, 16));
        Ok(())
    }

    #[test]
    #[ignore = "requires an installed matching-architecture JVM"]
    fn installed_jvm_handles_passthrough_and_legacy_memory_connections() -> Result<()> {
        use std::io::{BufRead as _, BufReader, Write as _};
        use std::net::TcpListener;
        use std::time::{Duration, Instant};

        let java = std::env::var_os("PRISM_TEST_LEGACY_JAVA")
            .ok_or_else(|| anyhow::anyhow!("Set PRISM_TEST_LEGACY_JAVA"))?;
        let library = super::super::jvm_library(std::path::Path::new(&java), &[])?;
        #[cfg(windows)]
        super::super::configure_windows_loader(&library)?;
        let vm = jni::JavaVM::with_libjvm(
            jni::InitArgsBuilder::new()
                .version(jni::JNIVersion::V8)
                .option("-Dsun.net.client.defaultConnectTimeout=5000")
                .option("-Dsun.net.client.defaultReadTimeout=5000")
                .build()?,
            || Ok(&library),
        )?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let server = std::thread::spawn(move || -> Result<String> {
            let expires = Instant::now() + Duration::from_secs(10);
            loop {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false)?;
                        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
                        let mut request = String::new();
                        let mut reader = BufReader::new(&mut stream);
                        reader.read_line(&mut request)?;
                        loop {
                            let mut header = String::new();
                            anyhow::ensure!(
                                reader.read_line(&mut header)? > 0,
                                "Incomplete HTTP fixture request"
                            );
                            if header == "\r\n" {
                                break;
                            }
                        }
                        stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nConnection: close\r\n\r\nA",
                        )?;
                        stream.shutdown(std::net::Shutdown::Write)?;
                        return Ok(request);
                    }
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < expires =>
                    {
                        std::thread::sleep(Duration::from_millis(10))
                    }
                    Err(error) => return Err(error.into()),
                }
            }
        });
        let test = {
            let mut env = vm.attach_current_thread()?;
            let test = (|| -> Result<()> {
                install(&mut env)?;
                let text = env.new_string(format!("http://{address}/ordinary-resource"))?;
                let url =
                    env.new_object("java/net/URL", "(Ljava/lang/String;)V", &[(&text).into()])?;
                let stream = env
                    .call_method(&url, "openStream", "()Ljava/io/InputStream;", &[])?
                    .l()?;
                assert_eq!(
                    env.call_method(&stream, "read", "()I", &[])?.i()?,
                    i32::from(b'A')
                );
                env.call_method(stream, "close", "()V", &[])?;
                let image = image_connection(&mut env, &url, b"image")?;
                assert_eq!(
                    env.call_method(&image, "getContentLength", "()I", &[])?
                        .i()?,
                    5
                );
                let stream = env
                    .call_method(image, "getInputStream", "()Ljava/io/InputStream;", &[])?
                    .l()?;
                assert_eq!(
                    env.call_method(stream, "read", "()I", &[])?.i()?,
                    i32::from(b'i')
                );
                Ok(())
            })();
            if matches!(env.exception_check(), Ok(true)) {
                let _ = env.exception_describe();
                let _ = env.exception_clear();
            }
            test
        };
        let request = server.join().expect("HTTP fixture panicked");
        unsafe { vm.destroy()? };
        assert!(request?.starts_with("GET /ordinary-resource "));
        test
    }
}
