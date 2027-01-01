-- The same as `text` in fill.lua, for Quarto 1: replaces the text with that of OVERGLYPH_TEXT, read by Quarto's own
-- reader with the options it used for the version on disk
function Pandoc(doc)
  local name = os.getenv("OVERGLYPH_TEXT")
  if not name then return doc end
  local file = assert(io.open(name, "rb"))
  local text = file:read("a")
  file:close()
  local reader = require("readqmd")
  local options = doc.meta.quarto_pandoc_reader_opts
  if not options then error("overglyph: no reader options") end
  local new = reader.readqmd(text, reader.meta_to_options(options))
  doc.blocks = new.blocks
  for _, key in ipairs({ "title", "subtitle", "abstract" }) do
    doc.meta[key] = new.meta[key]
  end
  return doc
end
