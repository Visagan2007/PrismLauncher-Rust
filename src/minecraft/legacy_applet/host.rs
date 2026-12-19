use std::ffi::{OsStr, OsString, c_void};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use jni::objects::{JClass, JObject, JObjectArray, JString, JValue};
use jni::sys::{jboolean, jint, jobject, jstring};
use jni::{InitArgsBuilder, JNIEnv, JNIVersion, JavaVM, NativeMethod};

use super::{bridge, online};

const LAUNCHER: &str = "net/minecraft/Launcher";
const LISTENER: &str = "prismrust/legacy/WindowListener";
const GAME: &str = "net/minecraft/client/Minecraft";
const APPLET: &str = "Ljava/applet/Applet;";
const MAP: &str = "Ljava/util/Map;";
const FRAME: &str = "javax/swing/JFrame";

type Native = (&'static str, &'static str, *mut c_void);

pub(super) fn run(vm_library: &Path, options: &[OsString], args: &[OsString]) -> Result<()> {
    let [
        title,
        player,
        session,
        width,
        height,
        maximize,
        server,
        port,
        demo,
        fallback @ ..,
    ] = args
    else {
        bail!("Missing legacy applet launch settings");
    };
    let title = title.to_string_lossy();
    let demo = demo == "true";
    let width = width
        .to_string_lossy()
        .parse()
        .context("Invalid applet width")?;
    let height = height
        .to_string_lossy()
        .parse()
        .context("Invalid applet height")?;
    let mut parameters = vec![
        ("username", player.as_os_str()),
        ("sessionid", session.as_os_str()),
        ("stand-alone", OsStr::new("true")),
        ("fullscreen", OsStr::new("false")),
    ];
    if demo {
        parameters.push(("demo", OsStr::new("true")));
    } else if !server.is_empty() {
        parameters.extend([("server", server.as_os_str()), ("port", port.as_os_str())]);
    }

    let vm = start_vm(vm_library, options)?;
    {
        let mut env = vm.attach_current_thread()?;
        if !crate::minecraft::profiler::wait_in_embedded_host(options)? {
            drop(env);
            unsafe { vm.destroy()? };
            return Ok(());
        }
        install_online_fixes(&mut env, options);
        let no_applet = options.iter().any(|option| option == "-Dprismrust.legacy.noapplet=true");
        let started = (|| {
            let classes = (!no_applet).then(|| register_bridges(&mut env))
                .transpose().context("Register the legacy applet interfaces")?;
            let class = configured_class(&mut env, "prismrust.legacy.mainClass", GAME)?;
            let game = env.find_class(&class)?;
            configure_directory(&mut env, &game).context("Configure the legacy game directory")?;
            let Some(classes) = classes else {
                return invoke_main(&mut env, &class, fallback);
            };
            let title = env.new_string(&*title)?;
            let frame = env.new_object(FRAME, "(Ljava/lang/String;)V", &[(&title).into()])?;
            if let Err(error) = show(
                &mut env,
                &classes,
                &frame,
                &parameters,
                width,
                height,
                maximize == "true",
            ) {
                report_exception(&mut env);
                let _ = env.call_method(&frame, "dispose", "()V", &[]);
                return Err(error);
            }
            Ok(())
        })();
        if let Err(error) = started {
            report_exception(&mut env);
            if no_applet {
                return Err(error).context("Start the legacy Minecraft main class");
            }
            if demo {
                return Err(error).context("Start the legacy Minecraft demo applet");
            }
            eprintln!("Legacy applet failed; trying the Minecraft main class: {error:#}");
            let result = fallback_main(&mut env, fallback);
            report_exception(&mut env);
            result.context("Start the legacy Minecraft main class")?;
        }
    }
    // No Rust thread retains a Java reference. DestroyJavaVM waits for the
    // applet, AWT and game threads, just as the java executable does.
    unsafe { vm.destroy()? };
    Ok(())
}

pub(super) fn run_main(vm_library: &Path, options: &[OsString], args: &[OsString]) -> Result<()> {
    let [class, args @ ..] = args else {
        bail!("Missing the Minecraft main class");
    };
    let vm = start_vm(vm_library, options)?;
    {
        let mut env = vm.attach_current_thread()?;
        if !crate::minecraft::profiler::wait_in_embedded_host(options)? {
            drop(env);
            unsafe { vm.destroy()? };
            return Ok(());
        }
        install_online_fixes(&mut env, options);
        let result = invoke_main(&mut env, &class.to_string_lossy().replace('.', "/"), args);
        report_exception(&mut env);
        result.context("Start the Minecraft main class")?;
    }
    // No Rust thread retains a JNI reference past this point.
    unsafe { vm.destroy()? };
    Ok(())
}

fn start_vm(vm_library: &Path, options: &[OsString]) -> Result<JavaVM> {
    #[cfg(target_os = "macos")]
    super::configure_macos_awt(options);
    let mut builder = InitArgsBuilder::new().version(JNIVersion::V8);
    for option in super::invocation_options(options)? {
        builder = builder.option(option);
    }
    #[cfg(windows)]
    super::configure_windows_loader(vm_library)?;
    JavaVM::with_libjvm(builder.build()?, || Ok(vm_library))
        .with_context(|| format!("Start the JVM at {}", vm_library.display()))
}

fn install_online_fixes(env: &mut JNIEnv<'_>, options: &[OsString]) {
    if options.iter().any(|option| option == super::ONLINE_FIXES_OPTION)
        && let Err(error) = online::install(env)
    {
        let _ = env.exception_clear();
        eprintln!("[WARN] Could not enable legacy Online Fixes: {error}");
    }
}

fn configure_directory(env: &mut JNIEnv<'_>, game: &JClass<'_>) -> Result<()> {
    let user_dir = env.new_string("user.dir")?;
    let property = env.new_string("minecraft.applet.TargetDirectory")?;
    let directory = env
        .call_static_method(
            "java/lang/System",
            "getProperty",
            "(Ljava/lang/String;)Ljava/lang/String;",
            &[(&user_dir).into()],
        )?
        .l()?;
    env.call_static_method(
        "java/lang/System",
        "setProperty",
        "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
        &[(&property).into(), (&directory).into()],
    )?;
    let file_class = env.find_class("java/io/File")?;
    let directory = env.new_object(&file_class, "(Ljava/lang/String;)V", &[(&directory).into()])?;
    let fields = JObjectArray::from(
        env.call_method(
            game,
            "getDeclaredFields",
            "()[Ljava/lang/reflect/Field;",
            &[],
        )?
        .l()?,
    );
    for index in 0..env.get_array_length(&fields)? {
        let field = env.get_object_array_element(&fields, index)?;
        let field_type = env
            .call_method(&field, "getType", "()Ljava/lang/Class;", &[])?
            .l()?;
        let modifiers = env.call_method(&field, "getModifiers", "()I", &[])?.i()?;
        // The legacy client stores its game directory in a private, static, non-final File.
        if modifiers & 0x001a == 0x000a && env.is_same_object(&field_type, &file_class)? {
            env.call_method(&field, "setAccessible", "(Z)V", &[true.into()])?;
            env.call_method(
                &field,
                "set",
                "(Ljava/lang/Object;Ljava/lang/Object;)V",
                &[(&JObject::null()).into(), (&directory).into()],
            )?;
            break;
        }
    }
    Ok(())
}

struct Classes<'local> {
    launcher: JClass<'local>,
    listener: JClass<'local>,
}

fn register_bridges<'local>(env: &mut JNIEnv<'local>) -> Result<Classes<'local>> {
    let loader = env
        .call_static_method(
            "java/lang/ClassLoader",
            "getSystemClassLoader",
            "()Ljava/lang/ClassLoader;",
            &[],
        )?
        .l()?;
    let launcher = define(
        env,
        &loader,
        LAUNCHER,
        "java/applet/Applet",
        &["java/applet/AppletStub"],
        &[("wrappedApplet", APPLET), ("params", MAP), ("active", "Z")],
        &[
            (
                "setParameter",
                "(Ljava/lang/String;Ljava/lang/String;)V",
                set_parameter as *mut c_void,
            ),
            ("replace", "(Ljava/applet/Applet;)V", replace as *mut c_void),
            ("init", "()V", init as *mut c_void),
            ("start", "()V", start as *mut c_void),
            ("stop", "()V", stop as *mut c_void),
            ("destroy", "()V", destroy as *mut c_void),
            ("isActive", "()Z", is_active as *mut c_void),
            (
                "getParameter",
                "(Ljava/lang/String;)Ljava/lang/String;",
                get_parameter as *mut c_void,
            ),
            ("appletResize", "(II)V", applet_resize as *mut c_void),
            (
                "getDocumentBase",
                "()Ljava/net/URL;",
                code_base as *mut c_void,
            ),
            ("getCodeBase", "()Ljava/net/URL;", code_base as *mut c_void),
        ],
        false,
    )?;
    let listener = define(
        env,
        &loader,
        LISTENER,
        "java/awt/event/WindowAdapter",
        &[],
        &[("launcher", "Lnet/minecraft/Launcher;")],
        &[(
            "windowClosing",
            "(Ljava/awt/event/WindowEvent;)V",
            close_window as *mut c_void,
        )],
        false,
    )?;
    Ok(Classes { launcher, listener })
}

pub(super) fn define<'local>(
    env: &mut JNIEnv<'local>,
    loader: &JObject<'_>,
    name: &str,
    superclass: &str,
    interfaces: &[&str],
    fields: &[(&str, &str)],
    natives: &[Native],
    url_constructor: bool,
) -> Result<JClass<'local>> {
    let methods: Vec<_> = natives.iter().map(|&(name, sig, _)| (name, sig)).collect();
    let bytes = if url_constructor {
        bridge::declarations_with_constructor(name, superclass, interfaces, fields, &methods, true)
    } else {
        bridge::declarations(name, superclass, interfaces, fields, &methods)
    };
    let class = env.define_class(name, loader, &bytes)?;
    let methods: Vec<_> = natives
        .iter()
        .map(|&(name, sig, fn_ptr)| NativeMethod {
            name: name.into(),
            sig: sig.into(),
            fn_ptr,
        })
        .collect();
    env.register_native_methods(&class, &methods)?;
    Ok(class)
}

fn show(
    env: &mut JNIEnv<'_>,
    classes: &Classes<'_>,
    frame: &JObject<'_>,
    parameters: &[(&str, &OsStr)],
    width: i32,
    height: i32,
    maximize: bool,
) -> Result<()> {
    let launcher = env.new_object(&classes.launcher, "()V", &[])?;
    let layout = env.new_object("java/awt/BorderLayout", "()V", &[])?;
    env.call_method(
        &launcher,
        "setLayout",
        "(Ljava/awt/LayoutManager;)V",
        &[(&layout).into()],
    )?;
    let params = env.new_object("java/util/HashMap", "()V", &[])?;
    for (key, value) in parameters {
        let key = env.new_string(key)?;
        let value = env.new_string(value.to_string_lossy())?;
        put_parameter(env, &params, &key, &value)?;
    }
    env.set_field(&launcher, "params", MAP, (&params).into())?;
    let applet_class = configured_class(env, "prismrust.legacy.appletClass", "net/minecraft/client/MinecraftApplet")?;
    let applet = env.new_object(&applet_class, "()V", &[])?;
    attach(env, &launcher, &applet)?;
    let size = env.new_object(
        "java/awt/Dimension",
        "(II)V",
        &[width.into(), height.into()],
    )?;
    env.call_method(
        &launcher,
        "setPreferredSize",
        "(Ljava/awt/Dimension;)V",
        &[(&size).into()],
    )?;
    if let Err(error) = set_icon(env, frame) {
        report_exception(env);
        eprintln!("Could not read the instance window icon: {error:#}");
    }
    env.call_method(frame, "setDefaultCloseOperation", "(I)V", &[0.into()])?; // DO_NOTHING_ON_CLOSE
    let listener = env.new_object(&classes.listener, "()V", &[])?;
    env.set_field(
        &listener,
        "launcher",
        "Lnet/minecraft/Launcher;",
        (&launcher).into(),
    )?;
    env.call_method(
        frame,
        "addWindowListener",
        "(Ljava/awt/event/WindowListener;)V",
        &[(&listener).into()],
    )?;
    env.call_method(
        frame,
        "add",
        "(Ljava/awt/Component;)Ljava/awt/Component;",
        &[(&launcher).into()],
    )?;
    env.call_method(frame, "pack", "()V", &[])?;
    env.call_method(
        frame,
        "setLocationRelativeTo",
        "(Ljava/awt/Component;)V",
        &[(&JObject::null()).into()],
    )?;
    if maximize {
        env.call_method(frame, "setExtendedState", "(I)V", &[6.into()])?; // MAXIMIZED_BOTH
    }
    lifecycle(env, &launcher, "init")?;
    change_active(env, &launcher, true)?;
    env.call_method(frame, "setVisible", "(Z)V", &[true.into()])?;
    Ok(())
}

fn system_property<'local>(env: &mut JNIEnv<'local>, property: &str) -> Result<JObject<'local>> {
    let key = env.new_string(property)?;
    Ok(env
        .call_static_method(
            "java/lang/System",
            "getProperty",
            "(Ljava/lang/String;)Ljava/lang/String;",
            &[(&key).into()],
        )?
        .l()?)
}

fn configured_class(env: &mut JNIEnv<'_>, property: &str, default: &str) -> Result<String> {
    let value = system_property(env, property)?;
    if value.is_null() {
        return Ok(default.to_owned());
    }
    let value = JString::from(value);
    let name = String::from(env.get_string(&value)?);
    Ok(name.replace('.', "/"))
}

fn set_icon(env: &mut JNIEnv<'_>, frame: &JObject<'_>) -> Result<()> {
    let path = system_property(env, "prismrust.legacy.windowIcon")?;
    if !path.is_null() {
        let file = env.new_object("java/io/File", "(Ljava/lang/String;)V", &[(&path).into()])?;
        let icon = env
            .call_static_method(
                "javax/imageio/ImageIO",
                "read",
                "(Ljava/io/File;)Ljava/awt/image/BufferedImage;",
                &[(&file).into()],
            )?
            .l()?;
        if !icon.is_null() {
            env.call_method(
                frame,
                "setIconImage",
                "(Ljava/awt/Image;)V",
                &[(&icon).into()],
            )?;
        }
    }
    Ok(())
}

fn fallback_main(env: &mut JNIEnv<'_>, args: &[OsString]) -> Result<()> {
    let class = configured_class(env, "prismrust.legacy.mainClass", GAME)?;
    invoke_main(env, &class, args)
}

fn invoke_main(env: &mut JNIEnv<'_>, class: &str, args: &[OsString]) -> Result<()> {
    let array = env.new_object_array(
        i32::try_from(args.len())?,
        "java/lang/String",
        JObject::null(),
    )?;
    for (index, arg) in args.iter().enumerate() {
        let value = env.new_string(arg.to_string_lossy())?;
        env.set_object_array_element(&array, index as i32, &value)?;
        env.delete_local_ref(value)?;
    }
    env.call_static_method(class, "main", "([Ljava/lang/String;)V", &[(&array).into()])?;
    Ok(())
}

fn report_exception(env: &mut JNIEnv<'_>) {
    if matches!(env.exception_check(), Ok(true)) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
}

fn callback<T: Default>(env: &mut JNIEnv<'_>, result: jni::errors::Result<T>) -> T {
    result.unwrap_or_else(|error| {
        if matches!(env.exception_check(), Ok(false)) {
            let _ = env.throw_new("java/lang/IllegalStateException", error.to_string());
        }
        T::default()
    })
}

fn attach(
    env: &mut JNIEnv<'_>,
    launcher: &JObject<'_>,
    applet: &JObject<'_>,
) -> jni::errors::Result<()> {
    env.set_field(launcher, "wrappedApplet", APPLET, applet.into())?;
    env.call_method(
        applet,
        "setStub",
        "(Ljava/applet/AppletStub;)V",
        &[launcher.into()],
    )?;
    let center = env.new_string("Center")?;
    env.call_method(
        launcher,
        "add",
        "(Ljava/awt/Component;Ljava/lang/Object;)V",
        &[applet.into(), (&center).into()],
    )?;
    Ok(())
}

fn lifecycle(env: &mut JNIEnv<'_>, launcher: &JObject<'_>, phase: &str) -> jni::errors::Result<()> {
    let applet = env.get_field(launcher, "wrappedApplet", APPLET)?.l()?;
    env.call_method(applet, phase, "()V", &[])?;
    Ok(())
}

fn change_active(
    env: &mut JNIEnv<'_>,
    launcher: &JObject<'_>,
    active: bool,
) -> jni::errors::Result<()> {
    lifecycle(env, launcher, if active { "start" } else { "stop" })?;
    env.set_field(launcher, "active", "Z", active.into())
}

fn put_parameter(
    env: &mut JNIEnv<'_>,
    params: &JObject<'_>,
    key: &JString<'_>,
    value: &JString<'_>,
) -> jni::errors::Result<()> {
    env.call_method(
        params,
        "put",
        "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;",
        &[JValue::Object(key), JValue::Object(value)],
    )?;
    Ok(())
}

extern "system" fn set_parameter(
    mut env: JNIEnv<'_>,
    launcher: JObject<'_>,
    key: JString<'_>,
    value: JString<'_>,
) {
    let result = (|| {
        let params = env.get_field(launcher, "params", MAP)?.l()?;
        put_parameter(&mut env, &params, &key, &value)
    })();
    callback(&mut env, result);
}

extern "system" fn get_parameter(
    mut env: JNIEnv<'_>,
    launcher: JObject<'_>,
    key: JString<'_>,
) -> jstring {
    let result = (|| {
        let params = env.get_field(launcher, "params", MAP)?.l()?;
        let value = env
            .call_method(
                params,
                "get",
                "(Ljava/lang/Object;)Ljava/lang/Object;",
                &[(&key).into()],
            )?
            .l()?;
        Ok(value.into_raw())
    })();
    callback(&mut env, result)
}

extern "system" fn replace(mut env: JNIEnv<'_>, launcher: JObject<'_>, applet: JObject<'_>) {
    let result = (|| {
        let previous = env.get_field(&launcher, "wrappedApplet", APPLET)?.l()?;
        env.call_method(
            &launcher,
            "remove",
            "(Ljava/awt/Component;)V",
            &[(&previous).into()],
        )?;
        // Early Forge starts the replacement's render thread before AWT can
        // lay it out. Give it the current canvas size before init or start.
        let size = env
            .call_method(&launcher, "getSize", "()Ljava/awt/Dimension;", &[])?
            .l()?;
        env.call_method(
            &applet,
            "setSize",
            "(Ljava/awt/Dimension;)V",
            &[(&size).into()],
        )?;
        attach(&mut env, &launcher, &applet)?;
        lifecycle(&mut env, &launcher, "init")?;
        change_active(&mut env, &launcher, true)?;
        env.call_method(launcher, "validate", "()V", &[])?;
        Ok(())
    })();
    callback(&mut env, result);
}

extern "system" fn init(mut env: JNIEnv<'_>, launcher: JObject<'_>) {
    let result = lifecycle(&mut env, &launcher, "init");
    callback(&mut env, result);
}

extern "system" fn start(mut env: JNIEnv<'_>, launcher: JObject<'_>) {
    let result = change_active(&mut env, &launcher, true);
    callback(&mut env, result);
}

extern "system" fn stop(mut env: JNIEnv<'_>, launcher: JObject<'_>) {
    let result = change_active(&mut env, &launcher, false);
    callback(&mut env, result);
}

extern "system" fn destroy(mut env: JNIEnv<'_>, launcher: JObject<'_>) {
    let result = lifecycle(&mut env, &launcher, "destroy");
    callback(&mut env, result);
}

extern "system" fn is_active(mut env: JNIEnv<'_>, launcher: JObject<'_>) -> jboolean {
    let result = env
        .get_field(launcher, "active", "Z")
        .and_then(|field| field.z())
        .map(u8::from);
    callback(&mut env, result)
}

extern "system" fn applet_resize(
    mut env: JNIEnv<'_>,
    launcher: JObject<'_>,
    width: jint,
    height: jint,
) {
    let result = (|| {
        let applet = env.get_field(launcher, "wrappedApplet", APPLET)?.l()?;
        env.call_method(applet, "setSize", "(II)V", &[width.into(), height.into()])?;
        Ok(())
    })();
    callback(&mut env, result);
}

extern "system" fn code_base(mut env: JNIEnv<'_>, _: JObject<'_>) -> jobject {
    let result = (|| {
        let url = env.new_string("http://www.minecraft.net/game/")?;
        env.new_object("java/net/URL", "(Ljava/lang/String;)V", &[(&url).into()])
            .map(JObject::into_raw)
    })();
    callback(&mut env, result)
}

extern "system" fn close_window(mut env: JNIEnv<'_>, listener: JObject<'_>, _: JObject<'_>) {
    static CLOSING: AtomicBool = AtomicBool::new(false);
    if CLOSING.swap(true, Ordering::Relaxed) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("applet-shutdown-timeout".into())
        .spawn(|| {
            std::thread::sleep(Duration::from_secs(30));
            std::process::exit(0);
        });
    if let Ok(launcher) = env
        .get_field(listener, "launcher", "Lnet/minecraft/Launcher;")
        .and_then(|field| field.l())
    {
        let _ = change_active(&mut env, &launcher, false);
        report_exception(&mut env);
        let _ = lifecycle(&mut env, &launcher, "destroy");
        report_exception(&mut env);
    }
    let _ = env.call_static_method("java/lang/System", "exit", "(I)V", &[0.into()]);
    std::process::exit(0);
}
