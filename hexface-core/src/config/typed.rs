//! Strict Xfconf accessors. Defaults apply only to absent or incompatible
//! values. Connection and permission errors stay visible to callers.
use super::{MAX_XFCONF_VALUE_NODES, XfconfChannel, XfconfError as Error, XfconfValue as V};
use std::collections::BTreeMap;

pub trait Setting: Sized {
    fn decode(value: &V) -> Option<Self>;
    fn encode(self) -> Result<V, Error>;
}

macro_rules! scalars {
    ($($kind:ident:$ty:ty),+) => {
        $(
        impl Setting for $ty {
            fn decode(value:&V)->Option<Self>{
                if let V::$kind(v)=value {Some(v.clone())}else{None}
            }
            fn encode(self)->Result<V,Error>{
                let v=V::$kind(self);
                v.validate()?;
                Ok(v)
            }
        }
        )+
        #[derive(Debug,Clone,Copy,PartialEq,Eq)]
        pub enum FieldType {$($kind),+}
        impl FieldType {
            fn accepts(self,value:&V)->bool{
                matches!((self,value),$((Self::$kind,V::$kind(_)))|+)
            }
        }
    };
}
scalars!(Byte:u8,Bool:bool,I16:i16,U16:u16,I32:i32,U32:u32,I64:i64,U64:u64,Double:f64,String:String);

impl Setting for Vec<V> {
    fn decode(value: &V) -> Option<Self> {
        if let V::Array(items) = value {
            Some(items.clone())
        } else {
            None
        }
    }
    fn encode(self) -> Result<V, Error> {
        if self.iter().any(|item| matches!(item, V::Array(_))) {
            return Err(Error::Invalid("nested array"));
        }
        let value = V::Array(self);
        value.validate()?;
        Ok(value)
    }
}
impl Setting for Vec<String> {
    fn decode(value: &V) -> Option<Self> {
        let V::Array(items) = value else {
            return None;
        };
        items.iter().map(String::decode).collect()
    }
    fn encode(self) -> Result<V, Error> {
        self.into_iter().map(V::String).collect::<Vec<_>>().encode()
    }
}
/// Xfconf RGBA arrays contain four doubles in red, green, blue, alpha order.
impl Setting for [f64; 4] {
    fn decode(value: &V) -> Option<Self> {
        let V::Array(items) = value else {
            return None;
        };
        let [V::Double(r), V::Double(g), V::Double(b), V::Double(a)] = items.as_slice() else {
            return None;
        };
        let rgba = [*r, *g, *b, *a];
        rgba.iter().all(|n| (0.0..=1.0).contains(n)).then_some(rgba)
    }
    fn encode(self) -> Result<V, Error> {
        if self.iter().any(|n| !(0.0..=1.0).contains(n)) {
            return Err(Error::Invalid("RGBA component"));
        }
        self.into_iter().map(V::Double).collect::<Vec<_>>().encode()
    }
}

impl Setting for hextk::color::GdkRgba {
    fn decode(value: &V) -> Option<Self> {
        let [r, g, b, a] = <[f64; 4]>::decode(value)?;
        Some(Self::new(r, g, b, a))
    }
    fn encode(self) -> Result<V, Error> {
        [self.red, self.green, self.blue, self.alpha].encode()
    }
}

/// An ordered record layout. Only its values are stored, matching libxfconf.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout(Vec<FieldType>);
impl Layout {
    pub fn new(fields: &[FieldType]) -> Result<Self, Error> {
        if fields.is_empty() || fields.len() >= MAX_XFCONF_VALUE_NODES {
            return Err(Error::Invalid("record length"));
        }
        Ok(Self(fields.to_vec()))
    }
    pub fn record(&self, fields: Vec<V>) -> Result<Record, Error> {
        if self.0.len() != fields.len()
            || !self.0.iter().zip(&fields).all(|(kind, v)| kind.accepts(v))
        {
            return Err(Error::Invalid("record field layout"));
        }
        for field in &fields {
            field.validate()?;
        }
        V::Array(fields.clone()).validate()?;
        Ok(Record {
            layout: self.clone(),
            fields,
        })
    }
    pub fn read(&self, c: &mut XfconfChannel, path: &str) -> Result<Option<Record>, Error> {
        match c.get(path)? {
            None => Ok(None),
            Some(V::Array(fields)) => self.record(fields).map(Some),
            _ => Err(Error::TypeMismatch(path.into())),
        }
    }
    pub fn write(&self, c: &mut XfconfChannel, path: &str, record: &Record) -> Result<(), Error> {
        if record.layout != *self {
            return Err(Error::Invalid("record field layout"));
        }
        c.set(path, V::Array(record.fields.clone()))
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    layout: Layout,
    fields: Vec<V>,
}
impl Record {
    pub fn fields(&self) -> &[V] {
        &self.fields
    }
}

/// Registrations are local to their owner and immutable after insertion.
#[derive(Default)]
pub struct Layouts(BTreeMap<String, Layout>);
impl Layouts {
    pub fn register(&mut self, name: &str, fields: &[FieldType]) -> Result<(), Error> {
        if name.is_empty() || self.0.contains_key(name) {
            return Err(Error::Invalid("empty or duplicate record name"));
        }
        self.0.insert(name.into(), Layout::new(fields)?);
        Ok(())
    }
    pub fn named(&self, name: &str) -> Result<&Layout, Error> {
        self.0
            .get(name)
            .ok_or(Error::Invalid("unregistered record name"))
    }
}
