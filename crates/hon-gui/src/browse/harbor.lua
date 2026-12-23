local BASE = "@BASE@"

local function get(path)
  local r = http.get(BASE .. path)
  if r.status ~= 200 then
    error("the site answered " .. r.status, 0)
  end
  return json.decode(r.body)
end

return {
  id = "harbor",
  name = "Harbor",
  lang = "en",
  api = 2,
  version = 1,
  requests_per_second = 50,

  lists = {
    { id = "popular", name = "Popular" },
    { id = "latest", name = "Latest" },
    { id = "finished", name = "Finished" },
  },

  settings = {
    {
      id = "server",
      type = "choice",
      name = "Image server",
      help = "Try another one when pages load slowly.",
      options = {
        { id = "main", name = "Main" },
        { id = "north", name = "North pier" },
        { id = "south", name = "South pier" },
      },
      default = "main",
    },
    {
      id = "small",
      type = "switch",
      name = "Smaller images",
      help = "Uses less data, and looks softer on a big screen.",
      default = false,
    },
  },

  browse = function(list, from)
    local page = get("/" .. hon.settings.server .. "/" .. list .. "/" .. (from or 1))
    for _, item in ipairs(page.results) do
      item.url = BASE .. "/series/" .. item.id
      item.cover = item.cover and BASE .. "/" .. item.cover
    end
    return page
  end,

  search = function()
    return {}
  end,

  chapters = function()
    return { { id = "1", number = "1" }, { id = "2", number = "2" } }
  end,

  pages = function()
    return {}
  end,
}
