//! JNI declarations for the JVM types required by the applet and early Forge.
//! Production classes contain only the Java superclass constructor call.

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
    let signature = if url_constructor { "(Ljava/net/URL;)V" } else { "()V" };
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

#[cfg(test)]
pub(super) fn test_main_class(name: &str) -> Vec<u8> {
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
    member(&mut body, &mut pool, 0x0009, "main", "([Ljava/lang/String;)V");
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
