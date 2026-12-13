using System;
using System.Text.Json;
using System.Text.Json.Serialization;
namespace Liveleek {
    internal sealed class JsonCodec {
        static readonly JsonSerializerOptions Options = new JsonSerializerOptions {
            PropertyNameCaseInsensitive = true, Converters = { new PrimitiveObjectConverter() }
        };
        public string Serialize(object value) => JsonSerializer.Serialize(value, value.GetType(), Options);
        public T Deserialize<T>(string value) => JsonSerializer.Deserialize<T>(value, Options);
        sealed class PrimitiveObjectConverter : JsonConverter<object> {
            public override object Read(ref Utf8JsonReader reader, Type type, JsonSerializerOptions options) {
                using var doc = JsonDocument.ParseValue(ref reader); var v = doc.RootElement;
                switch(v.ValueKind) {
                    case JsonValueKind.Null: return null;
                    case JsonValueKind.String: return v.GetString();
                    case JsonValueKind.True: return true;
                    case JsonValueKind.False: return false;
                    case JsonValueKind.Number: if(v.TryGetInt32(out int i)) return i; if(v.TryGetInt64(out long l)) return l; return v.GetDouble();
                    default: return v.Clone();
                }
            }
            public override void Write(Utf8JsonWriter writer, object value, JsonSerializerOptions options) {
                if(value.GetType()==typeof(object)) { writer.WriteStartObject(); writer.WriteEndObject(); }
                else JsonSerializer.Serialize(writer, value, value.GetType(), options);
            }
        }
    }
}
