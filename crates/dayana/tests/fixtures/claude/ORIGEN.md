# Fixtures de sesiones de Claude Code (F2-U17)

**Son sintéticas.** Se escribieron a mano siguiendo la forma que describe la decisión D7 de
`docs/planes/fase-2.md` (una entrada JSON por línea, con `type`, `message.role`, `message.content`
e `isMeta`). Nada está copiado de `~/.claude`. Las ha puesto a mano quien escribió las pruebas, no
las ha generado Claude Code.

**Se sustituirán en la G3** por salidas reales anonimizadas, para comprobar que la forma supuesta
es la que escribe Claude Code de verdad.

| Archivo | Qué cubre |
|---|---|
| `simple_text.jsonl` | `summary` delante; `content` como texto; el primer mensaje es el primero del usuario |
| `content_blocks.jsonl` | `content` como array de bloques `text`; una línea que no es de usuario delante |
| `meta_and_wrappers.jsonl` | `isMeta: true`, envoltorios que empiezan por `<` (órdenes, salida local, aviso) y, al final, el mensaje real |
| `tool_result_first.jsonl` | mensajes de usuario que solo llevan `tool_result` (se saltan) y uno con `tool_result` más `text` (también se salta) |
| `malformed_line.jsonl` | líneas que no son JSON, JSON cortado y JSON que no es un objeto, antes del mensaje real |
| `no_trailing_newline.jsonl` | última línea completa pero sin `\n` final: cuenta |
| `truncated_tail.jsonl` | última línea cortada a media: se ignora, así que no hay mensaje |
| `no_user.jsonl` | sin mensaje de usuario válido (rol o tipo equivocados) |
| `hidden_token_and_control.jsonl` | `token=abc123`, salto de línea, ESC, bidi y tabulador dentro del primer mensaje |
