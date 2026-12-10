use std::{fs, path::Path, process::Command};

use anyhow::{Context, Result, bail};
use serde_json::Value;

const BEGIN: &str = "<!-- BEGIN NATIVE API -->";
const END: &str = "<!-- END NATIVE API -->";

pub fn write(helper: &str, destination: &Path) -> Result<()> {
    let catalog: Value =
        serde_json::from_slice(&super::output(Command::new(helper).arg("list-tools"))?)?;
    let template = fs::read_to_string("resources/computer-use/SKILL.md")?;
    let (before, section) = template
        .split_once(BEGIN)
        .context("missing native API start marker")?;
    let (_, after) = section
        .split_once(END)
        .context("missing native API end marker")?;
    let mut api = String::from(
        r#"## API surface

Call these methods directly. Arguments use the native names shown below; conditional constraints are validated by the runtime.

```ts
type CuaResult = {
  content: Array<{ type: 'text'; text: string } | { type: 'image'; data: string; mimeType: string }>;
  structuredContent?: any;
  isError?: boolean;
};

declare const cua: {
  readonly platform: "macos";
"#,
    );
    for tool in catalog["tools"]
        .as_array()
        .context("missing native tools")?
    {
        let name = tool["name"].as_str().context("tool has no name")?;
        if name == "bring_to_front" {
            continue;
        }
        let schema = &tool["inputSchema"];
        let optional = if schema["required"]
            .as_array()
            .is_some_and(|required| !required.is_empty())
        {
            ""
        } else {
            "?"
        };
        api.push_str(&format!(
            "  {}(args{optional}: {}): Promise<CuaResult>;\n",
            property(name),
            type_name(schema, schema, &[])?
        ));
    }
    api.push_str("};\n```\n");
    if let Some(parent) = destination
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(destination, format!("{before}{BEGIN}\n{api}{END}{after}"))?;
    Ok(())
}

fn property(name: &str) -> String {
    let mut chars = name.chars();
    if chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, '_' | '$'))
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$'))
    {
        name.into()
    } else {
        Value::String(name.into()).to_string()
    }
}

fn type_name(schema: &Value, root: &Value, refs: &[&str]) -> Result<String> {
    if let Some(value) = schema.as_bool() {
        return Ok(if value { "unknown" } else { "never" }.into());
    }
    if let Some(reference) = schema["$ref"].as_str() {
        if refs.contains(&reference) {
            return Ok("unknown".into());
        }
        let pointer = reference
            .strip_prefix('#')
            .filter(|p| p.starts_with('/'))
            .with_context(|| format!("unsupported Cua schema reference: {reference}"))?;
        let target = root
            .pointer(pointer)
            .with_context(|| format!("missing Cua schema reference: {reference}"))?;
        let mut visited = refs.to_vec();
        visited.push(reference);
        return type_name(target, root, &visited);
    }
    if let Some(value) = schema.get("const") {
        return Ok(value.to_string());
    }
    if let Some(values) = schema["enum"].as_array() {
        return Ok(if values.is_empty() {
            "never".into()
        } else {
            values
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join(" | ")
        });
    }
    if let Some(types) = schema["type"].as_array() {
        return types
            .iter()
            .map(|kind| {
                let mut member = schema.clone();
                member["type"] = kind.clone();
                type_name(&member, root, refs)
            })
            .collect::<Result<Vec<_>>>()
            .map(|members| members.join(" | "));
    }
    if let Some(alternatives) = schema["oneOf"]
        .as_array()
        .or_else(|| schema["anyOf"].as_array())
    {
        let shaped = alternatives
            .iter()
            .filter(|item| {
                item.is_boolean()
                    || ["type", "properties", "$ref", "enum", "const"]
                        .iter()
                        .any(|key| item.get(key).is_some())
            })
            .map(|item| type_name(item, root, refs))
            .collect::<Result<Vec<_>>>()?;
        if !shaped.is_empty() {
            let union = shaped.join(" | ");
            if schema.get("properties").is_none() {
                return Ok(union);
            }
            let mut base = schema
                .as_object()
                .context("expected object schema")?
                .clone();
            base.remove("oneOf");
            base.remove("anyOf");
            return Ok(format!(
                "({}) & ({union})",
                type_name(&Value::Object(base), root, refs)?
            ));
        }
    }
    if let Some(parts) = schema["allOf"].as_array() {
        return parts
            .iter()
            .map(|item| Ok(format!("({})", type_name(item, root, refs)?)))
            .collect::<Result<Vec<_>>>()
            .map(|parts| parts.join(" & "));
    }
    let kind = schema["type"]
        .as_str()
        .unwrap_or(if schema["properties"].is_object() {
            "object"
        } else {
            ""
        });
    Ok(match kind {
        "integer" | "number" => "number".into(),
        "string" | "boolean" | "null" => kind.into(),
        "array" => {
            if let Some(items) = schema["items"].as_array() {
                format!(
                    "[{}]",
                    items
                        .iter()
                        .map(|item| type_name(item, root, refs))
                        .collect::<Result<Vec<_>>>()?
                        .join(", ")
                )
            } else {
                format!(
                    "Array<{}>",
                    type_name(
                        schema.get("items").unwrap_or(&Value::Bool(true)),
                        root,
                        refs
                    )?
                )
            }
        }
        "object" => {
            let mut properties = Vec::new();
            if let Some(fields) = schema["properties"].as_object() {
                for (key, value) in fields {
                    let required = schema["required"]
                        .as_array()
                        .is_some_and(|keys| keys.iter().any(|name| name.as_str() == Some(key)));
                    properties.push(format!(
                        "{}{}: {}",
                        property(key),
                        if required { "" } else { "?" },
                        type_name(value, root, refs)?
                    ));
                }
            }
            let additional = schema
                .get("additionalProperties")
                .unwrap_or(&Value::Bool(true));
            if additional != &Value::Bool(false) {
                properties.push(format!(
                    "[key: string]: {}",
                    type_name(additional, root, refs)?
                ));
            }
            if properties.is_empty() {
                "Record<string, never>".into()
            } else {
                format!("{{ {} }}", properties.join("; "))
            }
        }
        "" => "unknown".into(),
        other => bail!("unsupported Cua schema type: {other}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn schema_preserves_required_arguments_and_local_references() {
        let schema = json!({"properties": {"x-y": {"$ref": "#/$defs/number"}}, "required": ["x-y"],
            "additionalProperties": false, "$defs": {"number": {"type": ["integer", "null"]}}});
        assert_eq!(
            type_name(&schema, &schema, &[]).unwrap(),
            r#"{ "x-y": number | null }"#
        );
    }
}
