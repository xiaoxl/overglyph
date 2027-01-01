-- 在 Quarto 刚运行完代码（或者跳过了代码）的时候介入。
--   dump：把文档的结构写出来
--   stop：写出来就停下，不用再往下做
--   fill：用上次的结果代替没有运行的代码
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
  -- 连在一起的代码算一组：有的什么也不留下，分不清输出是谁的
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

function Pandoc(doc)
  if mode == "fill" then return fill(doc) end
  local file = assert(io.open(to, "wb"))
  file:write(pandoc.write(doc, "json"))
  file:close()
  if mode == "stop" then error("overglyph: enough") end
end
