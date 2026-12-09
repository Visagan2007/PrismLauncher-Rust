//! JNI declarations for the JVM types required by the applet and early Forge.
//! The only bytecode here is the Java superclass constructor call.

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
    member(&mut body, &mut pool, 0x0001, "<init>", "()V");
    word(&mut body, 1); // one Code attribute
    word(&mut body, pool.text("Code"));
    body.extend(17_u32.to_be_bytes());
    word(&mut body, 1); // max stack
    word(&mut body, 1); // one local, this
    body.extend(5_u32.to_be_bytes());
    let init = pool.text("<init>");
    let signature = pool.text("()V");
    let method = pool.pair(12, init, signature); // NameAndType
    let super_init = pool.pair(10, parent, method); // Methodref
    body.extend([0x2a, 0xb7]); // aload_0, invokespecial
    word(&mut body, super_init);
    body.push(0xb1); // return
    word(&mut body, 0); // exception table
    word(&mut body, 0); // Code attributes
    for &(name, signature) in natives {
        member(&mut body, &mut pool, 0x0101, name, signature); // public native
        word(&mut body, 0);
    }
    word(&mut body, 0); // class attributes

    let mut class = vec![0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 52]; // Java 8
    word(&mut class, pool.0.len() as u16 + 1);
    for entry in pool.0 {
        class.extend(entry);
    }
    class.extend(body);
    class
}
