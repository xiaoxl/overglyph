-- Steps in right after Quarto has run the code (or skipped it).
--   dump: write out the document's structure
--   stop: write it out and stop there, nothing further is needed
--   fill: use the previous results in place of code that was not run
--   text: only replace the text
-- With OVERGLYPH_TEXT, first replace the text with that file's, i.e. the unsaved state in the editor
local mode, path, to = os.getenv("OVERGLYPH_CELLS"), os.getenv("OVERGLYPH_FROM"), os.getenv("OVERGLYPH_TO")

local function is_block(b)
  return b.t == "CodeBlock" and b.classes[1] ~= nil and b.classes[1]:match("^{.*}$") ~= nil
end

local function is_inline(i)
  return i.t == "Code" and (i.text:match("^{[^}]*} ") or i.text:match("^r ")) ~= nil
end

local function read(name)
  local file = assert(io.open(name, "rb"))
  local text = file:read("a")
  file:close()
  return text
end

local function fill(doc)
  local cells = pandoc.json.decode(read(path), false)
  local count = { blocks = 0, inlines = 0 }
  -- Adjacent code cells count as one group: some leave nothing behind, so there is no telling whose output is whose
  local function pass(kind, is_code, mark)
    return function(list)
      local out, i, changed = {}, 1, false
      while i <= #list do
        if is_code(list[i]) then
          count[kind] = count[kind] + 1
          local cell = cells[kind][count[kind]]
          for _, code in ipairs(cell and cell.code or {}) do
            if i > #list or not is_code(list[i]) or list[i].text ~= code then error("overglyph: stale") end
            i = i + 1
          end
          if not cell or (i <= #list and is_code(list[i])) then error("overglyph: stale") end
          out[#out + 1] = mark("overglyph", tostring(count[kind]))
          changed = true
        else
          out[#out + 1] = list[i]
          i = i + 1
        end
      end
      if changed then return out end
    end
  end
  doc = doc:walk({ traverse = "topdown", Blocks = pass("blocks", is_block, pandoc.RawBlock) })
  doc = doc:walk({ traverse = "topdown", Inlines = pass("inlines", is_inline, pandoc.RawInline) })
  if count.blocks ~= #cells.blocks or count.inlines ~= #cells.inlines then error("overglyph: stale") end
  local function put(kind)
    return function(raw)
      if raw.format == "overglyph" then
        local made = pandoc.read(cells[kind][tonumber(raw.text)].made, "json").blocks
        if kind == "blocks" then return made end
        return made[1] and made[1].content or {}
      end
    end
  end
  return doc:walk({ RawBlock = put("blocks"), RawInline = put("inlines") })
end

-- q2 wraps labelled code in a figure or table before we get our turn. If the code is unchanged, use the wrapped one
-- from the version on disk
local function wrapped(old, new)
  local units, parent, count = {}, nil, 0
  old:walk({
    traverse = "topdown",
    Div = function(div)
      if div.content[1] and is_block(div.content[1]) then parent = div end
    end,
    CodeBlock = function(block)
      if is_block(block) then
        units[#units + 1] = { block = block, parent = parent }
        parent = nil
      end
    end,
  })
  -- Labels and captions have already been taken out of the code, so ignore them when comparing
  local function bare(text)
    return ("\n" .. text):gsub("\n#|[^\n]*", ""):gsub("^\n", "")
  end
  local blocks = new.blocks:walk({
    traverse = "topdown",
    CodeBlock = function(block)
      if not is_block(block) then return nil end
      count = count + 1
      local unit = units[count]
      if not unit or bare(unit.block.text) ~= bare(block.text) then error("overglyph: stale") end
      if unit.block.text == block.text then return nil end
      if not unit.parent then error("overglyph: stale") end
      return unit.parent, false
    end,
  })
  if count ~= #units then error("overglyph: stale") end
  return blocks
end

local function replace(doc, name)
  local ok, new = pcall(pandoc.read, read(name), "qmd")
  if not ok then error("overglyph: unfinished: " .. tostring(new):gsub("^.*pandoc.read failed: ", "")) end
  doc.blocks = wrapped(doc, new)
  for _, key in ipairs({ "title", "subtitle", "author", "date", "abstract", "keywords", "thanks" }) do
    doc.meta[key] = new.meta[key]
  end
  return doc
end

function Pandoc(doc)
  local text = os.getenv("OVERGLYPH_TEXT")
  if text then doc = replace(doc, text) end
  if mode == "text" then return doc end
  if mode == "fill" then return fill(doc) end
  local file = assert(io.open(to, "wb"))
  file:write(pandoc.write(doc, "json"))
  file:close()
  if mode == "stop" then error("overglyph: enough") end
end
