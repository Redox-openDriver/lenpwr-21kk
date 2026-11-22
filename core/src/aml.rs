use alloc::string::String;
use alloc::vec::Vec;

pub const MAX_TEXT: usize = 64 * 1024;
const MAX_DEPTH: usize = 8;
const MAX_ITEMS: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Integer(u64),
    String(String),
    Buffer(Vec<u8>),
    Package(Vec<Value>),
}

impl Value {
    pub fn integer(&self) -> Option<u64> {
        if let Value::Integer(value) = self { Some(*value) } else { None }
    }

    pub fn text(&self) -> Option<&str> {
        if let Value::String(text) = self { Some(text) } else { None }
    }

    pub fn items(&self) -> Option<&[Value]> {
        if let Value::Package(items) = self { Some(items) } else { None }
    }
}

struct Cursor<'a> {
    rest: &'a str,
}

impl<'a> Cursor<'a> {
    fn skip(&mut self) {
        self.rest = self.rest.trim_start();
    }

    fn eat(&mut self, word: &str) -> bool {
        self.skip();
        match self.rest.strip_prefix(word) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn number(&mut self) -> Option<u64> {
        self.skip();
        let (digits, radix) = match self.rest.strip_prefix("0x").or_else(|| self.rest.strip_prefix("0X")) {
            Some(hex) => (hex, 16),
            None => (self.rest, 10),
        };
        let end = digits.find(|c: char| !c.is_digit(radix)).unwrap_or(digits.len());
        let value = u64::from_str_radix(&digits[..end], radix).ok()?;
        self.rest = &digits[end..];
        Some(value)
    }

    fn quoted(&mut self) -> Option<String> {
        self.skip();
        let mut chars = self.rest.strip_prefix('"')?.char_indices();
        let mut text = String::new();
        while let Some((at, c)) = chars.next() {
            match c {
                '"' => {
                    self.rest = &self.rest[at + 2..];
                    return Some(text);
                }
                '\\' => text.push(chars.next()?.1),
                c => text.push(c),
            }
        }
        None
    }

    fn list(&mut self, depth: usize) -> Option<Vec<Value>> {
        if !self.eat("[") {
            return None;
        }
        let mut items = Vec::new();
        loop {
            if self.eat("]") {
                return Some(items);
            }
            if items.len() >= MAX_ITEMS {
                return None;
            }
            items.push(self.value(depth + 1)?);
            if !self.eat(",") {
                return self.eat("]").then_some(items);
            }
        }
    }

    fn value(&mut self, depth: usize) -> Option<Value> {
        if depth > MAX_DEPTH {
            return None;
        }
        let value = if self.eat("Integer(") {
            Value::Integer(self.number()?)
        } else if self.eat("String(") {
            Value::String(self.quoted()?)
        } else if self.eat("Buffer(") {
            let mut bytes = Vec::new();
            for item in self.list(depth)? {
                bytes.push(u8::try_from(item.integer()?).ok()?);
            }
            Value::Buffer(bytes)
        } else if self.eat("Package(") {
            let _ = self.eat("contents:");
            Value::Package(self.list(depth)?)
        } else {
            let number = self.number()?;
            return Some(Value::Integer(number));
        };
        self.eat(")").then_some(value)
    }
}

pub fn parse(text: &str) -> Option<Value> {
    if text.len() > MAX_TEXT {
        return None;
    }
    let mut cursor = Cursor { rest: text };
    let value = cursor.value(0)?;
    cursor.skip();
    cursor.rest.is_empty().then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn integers_strings_buffers_and_nested_packages_read_back_and_junk_is_refused() {
        assert_eq!(parse("Integer(0x1F)"), Some(Value::Integer(31)));
        assert_eq!(parse(" String(\"L22D3PE0\") "), Some(Value::String("L22D3PE0".into())));
        assert_eq!(parse("Buffer([1, 2, 255])"), Some(Value::Buffer(vec![1, 2, 255])));
        let package = parse("Package(contents:[Integer(2), Integer(6500), Package(contents:[String(\"a\\\"b\")]), Buffer([])])").unwrap();
        assert_eq!(
            package,
            Value::Package(vec![Value::Integer(2), Value::Integer(6500), Value::Package(vec![Value::String("a\"b".into())]), Value::Buffer(vec![])])
        );
        assert_eq!(parse("Package(contents:[])"), Some(Value::Package(vec![])));
        for junk in ["", "Integer(x)", "Buffer([256])", "String(\"open", "Package(contents:[Integer(1)", "Integer(1) tail", "Thing(1)"] {
            assert_eq!(parse(junk), None, "{junk}");
        }
        let deep = "Package(contents:[".repeat(20) + &"])".repeat(20);
        assert_eq!(parse(&deep), None);
    }
}
