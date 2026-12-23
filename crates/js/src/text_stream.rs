//! In-memory UTF-8 streams for the two JavaScript hosts. No file or attachment access.

use crate::host::{arg, error, s};
use crate::{Context, JsObject, JsResult, JsValue, NativeFunction, ObjectInitializer, js_string};
use boa_engine::object::builtins::{JsArrayBuffer, JsWeakMap};
use std::fmt::Write;

/// A full read can expand to twice this many ASCII hex digits.
const MAX_BYTES: usize = 1 << 20;

/// Private storage shared by this util object's converters. The map lets an unreachable
/// stream release its bytes and keeps the cursor out of reach of script property writes.
pub(crate) fn converters(ctx: &mut Context) -> (NativeFunction, NativeFunction) {
    let streams = JsWeakMap::new(ctx);
    (NativeFunction::from_copy_closure_with_captures(encode, streams.clone()), NativeFunction::from_copy_closure_with_captures(decode, streams))
}

fn check_charset(args: &[JsValue], ctx: &mut Context) -> JsResult<()> {
    let charset = arg(args, 1);
    if !charset.is_undefined() && !charset.is_null() {
        let encoding = charset.to_string(ctx)?;
        if encoding.len() != 5 || !encoding.to_std_string_escaped().eq_ignore_ascii_case("utf-8") {
            return Err(error("PdfCraft text streams support only UTF-8"));
        }
    }
    Ok(())
}

fn encode(_: &JsValue, args: &[JsValue], streams: &JsWeakMap, ctx: &mut Context) -> JsResult<JsValue> {
    check_charset(args, ctx)?;
    let input = args.first().ok_or_else(|| error("util.streamFromString needs a string"))?.to_string(ctx)?;
    let too_large = || error("util.streamFromString exceeds the 1 MiB UTF-8 limit");
    if input.len() > MAX_BYTES {
        return Err(too_large());
    }
    let text = input.to_std_string().map_err(|_| error("util.streamFromString needs valid Unicode"))?;
    if text.len() > MAX_BYTES {
        return Err(too_large());
    }
    let buffer = JsArrayBuffer::new(text.len(), ctx)?;
    buffer.data_mut().ok_or_else(|| error("stream buffer unavailable"))?.copy_from_slice(text.as_bytes());
    let buffer = JsObject::from(buffer);
    buffer.create_data_property_or_throw(js_string!("cursor"), 0, ctx)?;
    let method = NativeFunction::from_copy_closure_with_captures(read, streams.clone());
    let stream = ObjectInitializer::new(ctx).function(method, js_string!("read"), 1).build();
    streams.set(&stream, buffer.into(), ctx)?;
    Ok(stream.into())
}

fn buffer_for(stream: &JsValue, streams: &JsWeakMap, ctx: &mut Context) -> JsResult<(JsArrayBuffer, usize)> {
    let invalid = || error("expected a ReadStream created by util.streamFromString");
    let key = stream.as_object().ok_or_else(invalid)?;
    let buffer = JsArrayBuffer::from_object(streams.get(&key, ctx)?.as_object().ok_or_else(invalid)?)?;
    let cursor = JsObject::from(buffer.clone()).get(js_string!("cursor"), ctx)?.to_u32(ctx)?;
    Ok((buffer, cursor as usize))
}

fn read(this: &JsValue, args: &[JsValue], streams: &JsWeakMap, ctx: &mut Context) -> JsResult<JsValue> {
    let count = arg(args, 0).to_number(ctx)?;
    if !count.is_finite() || count < 0.0 || count.fract() != 0.0 {
        return Err(error("ReadStream.read needs a non-negative whole byte count"));
    }
    let (buffer, cursor) = buffer_for(this, streams, ctx)?;
    let end = cursor.saturating_add(count.min(MAX_BYTES as f64) as usize).min(buffer.byte_length());
    let mut hex = String::new();
    {
        let bytes = buffer.data().ok_or_else(|| error("stream buffer unavailable"))?;
        for byte in bytes.get(cursor..end).ok_or_else(|| error("invalid stream cursor"))? {
            write!(hex, "{byte:02X}").map_err(|_| error("cannot format stream bytes"))?;
        }
    }
    JsObject::from(buffer).set(js_string!("cursor"), end, true, ctx)?;
    Ok(s(&hex))
}

fn decode(_: &JsValue, args: &[JsValue], streams: &JsWeakMap, ctx: &mut Context) -> JsResult<JsValue> {
    check_charset(args, ctx)?;
    let (buffer, cursor) = buffer_for(&arg(args, 0), streams, ctx)?;
    let text = {
        let bytes = buffer.data().ok_or_else(|| error("stream buffer unavailable"))?;
        let rest = bytes.get(cursor..).ok_or_else(|| error("invalid stream cursor"))?;
        s(std::str::from_utf8(rest).map_err(|_| error("remaining stream bytes are not valid UTF-8"))?)
    };
    JsObject::from(buffer.clone()).set(js_string!("cursor"), buffer.byte_length(), true, ctx)?;
    Ok(text)
}
