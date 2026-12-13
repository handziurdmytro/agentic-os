extra=${1:-extra}

send() {
  printf '%s\n' "$1"
}

reply() {
  send "{\"jsonrpc\":\"2.0\",\"id\":$1,\"result\":$2,\"unknownField\":1}"
}

text() {
  reply "$1" "{\"content\":[{\"type\":\"text\",\"text\":\"$2\"}],\"isError\":$3}"
}

page1='{"tools":[{"name":"echo","description":"Echo a fixed text","inputSchema":{"type":"object","properties":{"x":{"type":"string"}},"additionalProperties":true},"annotations":{"readOnlyHint":true,"title":"Echo"}},{"name":"fail","inputSchema":{"type":"object"}},{"name":"bad.name","inputSchema":{"type":"object"}}],"nextCursor":"p2"}'
page2="{\"tools\":[{\"name\":\"sleep\"},{\"name\":\"die\"},{\"name\":\"env\"},{\"name\":\"big\"},{\"name\":\"$extra\"},{\"broken\":true}]}"

while IFS= read -r line; do
  id=
  method=
  [[ $line =~ \"id\":([0-9]+) ]] && id=${BASH_REMATCH[1]}
  [[ $line =~ \"method\":\"([^\"]+)\" ]] && method=${BASH_REMATCH[1]}
  case $method in
    initialize)
      send 'not json, a stray log line'
      reply "$id" '{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"fake","version":"1"}}'
      ;;
    tools/list)
      if [[ $line == *'"cursor":"p2"'* ]]; then
        reply "$id" "$page2"
      else
        reply "$id" "$page1"
      fi
      ;;
    tools/call)
      [[ $line =~ \"name\":\"([^\"]+)\" ]]
      tool=${BASH_REMATCH[1]}
      case $tool in
        echo)
          send '{"jsonrpc":"2.0","method":"notifications/message","params":{"level":"info","data":"working"}}'
          send '{"jsonrpc":"2.0","id":"srv-1","method":"ping"}'
          reply "$id" '{"content":[{"type":"text","text":"hello"},{"type":"image","data":"AAAA","mimeType":"image/png"},{"type":"hologram"}],"isError":false}'
          ;;
        fail) text "$id" "it failed" true ;;
        sleep) sleep 30; text "$id" "late" false ;;
        die) exit 3 ;;
        env) text "$id" "HOME=${HOME:-unset} CARGO=${CARGO:-unset}" false ;;
        big)
          printf -v big '%*s' 70000 ''
          text "$id" "${big// /x}" false
          ;;
        *) send "{\"jsonrpc\":\"2.0\",\"id\":$id,\"error\":{\"code\":-32602,\"message\":\"unknown tool $tool\"}}" ;;
      esac
      ;;
  esac
done
