//! JNI declarations for the JVM types required by the applet and early Forge.
//! Generate the JVM bridge and profiler entry classes directly in Rust.

struct ConstantPool(Vec<Vec<u8>>);

impl ConstantPool {
    fn entry(&mut self, tag: u8, bytes: &[u8]) -> u16 {
        let mut entry = vec![tag];
        entry.extend(bytes);
        self.0.push(entry);
        self.0.len() as u16
    }

    fn text(&mut self, value: &str) -> u16 {
        debug_assert!(value.is_ascii());
        let mut bytes = Vec::new();
        word(&mut bytes, value.len() as u16);
        bytes.extend(value.as_bytes());
        self.entry(1, &bytes)
    }

    fn class(&mut self, name: &str) -> u16 {
        let name = self.text(name);
        self.entry(7, &name.to_be_bytes())
    }

    fn pair(&mut self, tag: u8, left: u16, right: u16) -> u16 {
        let mut bytes = Vec::new();
        word(&mut bytes, left);
        word(&mut bytes, right);
        self.entry(tag, &bytes)
    }

    fn member_ref(&mut self, tag: u8, owner: &str, name: &str, signature: &str) -> u16 {
        let owner = self.class(owner);
        let name = self.text(name);
        let signature = self.text(signature);
        let member = self.pair(12, name, signature);
        self.pair(tag, owner, member)
    }

    fn string(&mut self, value: &str) -> anyhow::Result<u16> {
        // A JVM constant-pool string uses modified UTF-8, including surrogate
        // pairs for supplementary characters in custom main class names.
        let mut encoded = Vec::new();
        for unit in value.encode_utf16() {
            match unit {
                1..=0x7f => encoded.push(unit as u8),
                0..=0x7ff => encoded.extend([0xc0 | (unit >> 6) as u8, 0x80 | (unit & 0x3f) as u8]),
                _ => encoded.extend([
                    0xe0 | (unit >> 12) as u8,
                    0x80 | ((unit >> 6) & 0x3f) as u8,
                    0x80 | (unit & 0x3f) as u8,
                ]),
            }
        }
        let mut bytes = Vec::new();
        word(&mut bytes, u16::try_from(encoded.len())?);
        bytes.extend(encoded);
        let text = self.entry(1, &bytes);
        Ok(self.entry(8, &text.to_be_bytes()))
    }
}

fn word(bytes: &mut Vec<u8>, value: u16) {
    bytes.extend(value.to_be_bytes());
}

fn member(bytes: &mut Vec<u8>, pool: &mut ConstantPool, flags: u16, name: &str, signature: &str) {
    word(bytes, flags);
    word(bytes, pool.text(name));
    word(bytes, pool.text(signature));
}

pub(super) fn declarations(
    name: &str,
    superclass: &str,
    interfaces: &[&str],
    fields: &[(&str, &str)],
    natives: &[(&str, &str)],
) -> Vec<u8> {
    declarations_with_constructor(name, superclass, interfaces, fields, natives, false)
}

pub(super) fn declarations_with_constructor(
    name: &str,
    superclass: &str,
    interfaces: &[&str],
    fields: &[(&str, &str)],
    natives: &[(&str, &str)],
    url_constructor: bool,
) -> Vec<u8> {
    let mut pool = ConstantPool(Vec::new());
    let this = pool.class(name);
    let parent = pool.class(superclass);
    let mut body = Vec::new();
    word(&mut body, 0x0031); // public, final, ACC_SUPER
    word(&mut body, this);
    word(&mut body, parent);
    word(&mut body, interfaces.len() as u16);
    for interface in interfaces {
        word(&mut body, pool.class(interface));
    }
    word(&mut body, fields.len() as u16);
    for &(name, signature) in fields {
        member(&mut body, &mut pool, 0x0002, name, signature);
        word(&mut body, 0); // attributes
    }
    word(&mut body, natives.len() as u16 + 1);
    let signature = if url_constructor {
        "(Ljava/net/URL;)V"
    } else {
        "()V"
    };
    member(&mut body, &mut pool, 0x0001, "<init>", signature);
    word(&mut body, 1); // one Code attribute
    word(&mut body, pool.text("Code"));
    let extra = u16::from(url_constructor);
    body.extend((17 + u32::from(extra)).to_be_bytes());
    word(&mut body, 1 + extra); // stack
    word(&mut body, 1 + extra); // this, plus the URL when present
    body.extend((5 + u32::from(extra)).to_be_bytes());
    let init = pool.text("<init>");
    let signature = pool.text(signature);
    let method = pool.pair(12, init, signature); // NameAndType
    let super_init = pool.pair(10, parent, method); // Methodref
    body.push(0x2a); // aload_0
    if url_constructor {
        body.push(0x2b); // aload_1
    }
    body.push(0xb7); // invokespecial
    word(&mut body, super_init);
    body.push(0xb1); // return
    word(&mut body, 0); // exception table
    word(&mut body, 0); // Code attributes
    for &(name, signature) in natives {
        member(&mut body, &mut pool, 0x0101, name, signature); // public native
        word(&mut body, 0);
    }
    word(&mut body, 0); // class attributes

    class_file(pool, body)
}

fn class_file(pool: ConstantPool, body: Vec<u8>) -> Vec<u8> {
    let mut class = vec![0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 52]; // Java 8
    word(&mut class, pool.0.len() as u16 + 1);
    for entry in pool.0 {
        class.extend(entry);
    }
    class.extend(body);
    class
}

fn instruction(code: &mut Vec<u8>, opcode: u8, operand: u16) {
    code.push(opcode);
    word(code, operand);
}

/// Emit a single JVM entry class which connects to the local Rust launch gate,
/// and invokes the original public static main method only after release.
/// It uses JDK socket and method-handle APIs and needs no debugging agent.
pub(in crate::minecraft) fn profiler_gate_class(
    name: &str,
    target: &str,
    port: u16,
    token: &str,
) -> anyhow::Result<Vec<u8>> {
    let mut pool = ConstantPool(Vec::new());
    let this = pool.class(name);
    let parent = pool.class("java/lang/Object");
    let socket = pool.class("java/net/Socket");
    let socket_init = pool.member_ref(10, "java/net/Socket", "<init>", "(Ljava/lang/String;I)V");
    let output = pool.member_ref(
        10,
        "java/net/Socket",
        "getOutputStream",
        "()Ljava/io/OutputStream;",
    );
    let input = pool.member_ref(
        10,
        "java/net/Socket",
        "getInputStream",
        "()Ljava/io/InputStream;",
    );
    let close = pool.member_ref(10, "java/net/Socket", "close", "()V");
    let data_output = pool.class("java/io/DataOutputStream");
    let output_init = pool.member_ref(
        10,
        "java/io/DataOutputStream",
        "<init>",
        "(Ljava/io/OutputStream;)V",
    );
    let write_token = pool.member_ref(
        10,
        "java/io/DataOutputStream",
        "writeUTF",
        "(Ljava/lang/String;)V",
    );
    let flush = pool.member_ref(10, "java/io/DataOutputStream", "flush", "()V");
    let data_input = pool.class("java/io/DataInputStream");
    let input_init = pool.member_ref(
        10,
        "java/io/DataInputStream",
        "<init>",
        "(Ljava/io/InputStream;)V",
    );
    let read_release = pool.member_ref(10, "java/io/DataInputStream", "readBoolean", "()Z");
    let lookup = pool.member_ref(
        10,
        "java/lang/invoke/MethodHandles",
        "lookup",
        "()Ljava/lang/invoke/MethodHandles$Lookup;",
    );
    let system_loader = pool.member_ref(
        10,
        "java/lang/ClassLoader",
        "getSystemClassLoader",
        "()Ljava/lang/ClassLoader;",
    );
    let load_class = pool.member_ref(
        10,
        "java/lang/ClassLoader",
        "loadClass",
        "(Ljava/lang/String;)Ljava/lang/Class;",
    );
    let void_type = pool.member_ref(9, "java/lang/Void", "TYPE", "Ljava/lang/Class;");
    let method_type = pool.member_ref(
        10,
        "java/lang/invoke/MethodType",
        "methodType",
        "(Ljava/lang/Class;Ljava/lang/Class;)Ljava/lang/invoke/MethodType;",
    );
    let find_main = pool.member_ref(10, "java/lang/invoke/MethodHandles$Lookup", "findStatic", "(Ljava/lang/Class;Ljava/lang/String;Ljava/lang/invoke/MethodType;)Ljava/lang/invoke/MethodHandle;");
    let invoke_main = pool.member_ref(
        10,
        "java/lang/invoke/MethodHandle",
        "invokeExact",
        "([Ljava/lang/String;)V",
    );
    let host = pool.string("127.0.0.1")?;
    let port = pool.entry(3, &u32::from(port).to_be_bytes());
    let token = pool.string(token)?;
    let target = pool.string(target)?;
    let main = pool.string("main")?;
    let args = pool.class("[Ljava/lang/String;");

    let mut code = Vec::new();
    // Socket socket = new Socket("127.0.0.1", port);
    instruction(&mut code, 0xbb, socket); // new
    code.push(0x59); // dup
    // Include the literal port as an int constant, even for high ports.
    instruction(&mut code, 0x13, host); // ldc_w
    instruction(&mut code, 0x13, port);
    instruction(&mut code, 0xb7, socket_init); // invokespecial
    code.push(0x4c); // astore_1
    // DataOutputStream output = new DataOutputStream(socket.getOutputStream());
    instruction(&mut code, 0xbb, data_output);
    code.extend([0x59, 0x2b]); // dup, aload_1
    instruction(&mut code, 0xb6, output); // invokevirtual
    instruction(&mut code, 0xb7, output_init);
    code.push(0x4d); // astore_2
    code.push(0x2c); // aload_2
    instruction(&mut code, 0x13, token);
    instruction(&mut code, 0xb6, write_token);
    code.push(0x2c);
    instruction(&mut code, 0xb6, flush);
    // Wait for the release decision. EOF aborts and a false decision returns
    // cleanly without invoking the Minecraft main method.
    instruction(&mut code, 0xbb, data_input);
    code.extend([0x59, 0x2b]);
    instruction(&mut code, 0xb6, input);
    instruction(&mut code, 0xb7, input_init);
    instruction(&mut code, 0xb6, read_release);
    code.push(0x2b); // aload_1 (the release boolean remains on the stack)
    instruction(&mut code, 0xb6, close);
    code.extend([0x9a, 0, 4, 0xb1]); // ifne game_entry; return
    let game_entry = u16::try_from(code.len())?;
    // Resolve and invoke the game main method with the original arguments.
    instruction(&mut code, 0xb8, lookup); // invokestatic
    instruction(&mut code, 0xb8, system_loader);
    instruction(&mut code, 0x13, target);
    instruction(&mut code, 0xb6, load_class);
    instruction(&mut code, 0x13, main);
    instruction(&mut code, 0xb2, void_type); // getstatic
    instruction(&mut code, 0x13, args);
    instruction(&mut code, 0xb8, method_type);
    instruction(&mut code, 0xb6, find_main);
    code.push(0x2a); // aload_0
    instruction(&mut code, 0xb6, invoke_main);
    code.push(0xb1); // return

    let mut body = Vec::new();
    for value in [0x0031, this, parent, 0, 0, 1] {
        word(&mut body, value);
    }
    member(
        &mut body,
        &mut pool,
        0x0009,
        "main",
        "([Ljava/lang/String;)V",
    );
    word(&mut body, 1);
    word(&mut body, pool.text("Code"));
    // The conditional return needs an explicit stack-map frame at game_entry.
    // Append the initialized Socket and DataOutputStream locals to the main
    // method's implicit args frame. The operand stack is empty at the branch.
    let mut frame = vec![0, 1, 253]; // one frame, append_frame (two locals)
    word(&mut frame, game_entry);
    frame.push(7); // Object_variable_info
    word(&mut frame, socket);
    frame.push(7);
    word(&mut frame, data_output);
    let stack_map = pool.text("StackMapTable");
    let length = code.len() as u32;
    body.extend((12 + length + 6 + frame.len() as u32).to_be_bytes());
    word(&mut body, 5); // operand stack
    word(&mut body, 3); // args, socket, data output
    body.extend(length.to_be_bytes());
    body.extend(code);
    word(&mut body, 0); // exception table
    word(&mut body, 1); // Code attributes
    word(&mut body, stack_map);
    body.extend((frame.len() as u32).to_be_bytes());
    body.extend(frame);
    word(&mut body, 0); // class attributes
    Ok(class_file(pool, body))
}

#[cfg(test)]
pub(in crate::minecraft) fn test_main_class(name: &str) -> Vec<u8> {
    let mut pool = ConstantPool(Vec::new());
    let this = pool.class(name);
    let parent = pool.class("java/lang/Object");
    let system = pool.class("java/lang/System");
    let print_stream = pool.class("java/io/PrintStream");
    let output = pool.text("out");
    let output_type = pool.text("Ljava/io/PrintStream;");
    let output = pool.pair(12, output, output_type);
    let output = pool.pair(9, system, output);
    let println = pool.text("println");
    let println_type = pool.text("(Ljava/lang/String;)V");
    let println = pool.pair(12, println, println_type);
    let println = pool.pair(10, print_stream, println);
    let mut body = Vec::new();
    for value in [0x0031, this, parent, 0, 0, 1] {
        word(&mut body, value);
    }
    member(
        &mut body,
        &mut pool,
        0x0009,
        "main",
        "([Ljava/lang/String;)V",
    );
    word(&mut body, 1);
    word(&mut body, pool.text("Code"));
    body.extend(22_u32.to_be_bytes());
    word(&mut body, 3);
    word(&mut body, 1);
    body.extend(10_u32.to_be_bytes());
    // System.out.println(args[0]);
    body.push(0xb2);
    word(&mut body, output);
    body.extend([0x2a, 0x03, 0x32, 0xb6]);
    word(&mut body, println);
    body.push(0xb1);
    body.extend([0; 6]); // exception table, code attributes, class attributes
    class_file(pool, body)
}

#[cfg(test)]
pub(super) fn test_applet_class(name: &str) -> Vec<u8> {
    let mut pool = ConstantPool(Vec::new());
    let this = pool.class(name);
    let parent = pool.class("java/applet/Applet");
    let system = pool.class("java/lang/System");
    let print_stream = pool.class("java/io/PrintStream");
    let init = pool.text("<init>");
    let void = pool.text("()V");
    let constructor = pool.pair(12, init, void);
    let constructor = pool.pair(10, parent, constructor);
    let output = pool.text("out");
    let output_type = pool.text("Ljava/io/PrintStream;");
    let output = pool.pair(12, output, output_type);
    let output = pool.pair(9, system, output);
    let println = pool.text("println");
    let println_type = pool.text("(Ljava/lang/String;)V");
    let println = pool.pair(12, println, println_type);
    let println = pool.pair(10, print_stream, println);
    let exit = pool.text("exit");
    let exit_type = pool.text("(I)V");
    let exit = pool.pair(12, exit, exit_type);
    let exit = pool.pair(10, system, exit);
    let marker = pool.text("Custom legacy applet initialized");
    let marker = pool.entry(8, &marker.to_be_bytes());

    let mut body = Vec::new();
    for value in [0x0031, this, parent, 0, 0, 3] {
        word(&mut body, value);
    }
    let mut constructor_code = vec![0x2a, 0xb7]; // aload_0, invokespecial
    word(&mut constructor_code, constructor);
    constructor_code.push(0xb1); // return
    let mut init_code = vec![0xb2]; // getstatic System.out
    word(&mut init_code, output);
    init_code.push(0x13); // ldc_w
    word(&mut init_code, marker);
    init_code.push(0xb6); // invokevirtual PrintStream.println
    word(&mut init_code, println);
    init_code.push(0xb1);
    let mut start_code = vec![0x03, 0xb8]; // iconst_0, invokestatic System.exit
    word(&mut start_code, exit);
    start_code.push(0xb1);
    for (method, code) in [
        ("<init>", constructor_code),
        ("init", init_code),
        ("start", start_code),
    ] {
        member(&mut body, &mut pool, 0x0001, method, "()V");
        word(&mut body, 1);
        word(&mut body, pool.text("Code"));
        let length = code.len() as u32;
        body.extend((12 + length).to_be_bytes());
        word(&mut body, 2); // operand stack
        word(&mut body, 1); // this
        body.extend(length.to_be_bytes());
        body.extend(code);
        body.extend([0; 4]); // exception table and code attributes
    }
    word(&mut body, 0); // class attributes
    class_file(pool, body)
}
