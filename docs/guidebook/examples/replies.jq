# The answers of a run, as replies for the adapter "scripted".
[paths(type == "object" and .meta.prompt_sent?) as $path
  | getpath($path).value as $value
  | {
      key: ($path | join(".")),
      value: [{text: (
        if ($value | type) == "string" then $value
        else ($value | tojson) end)}]
    }]
| from_entries
