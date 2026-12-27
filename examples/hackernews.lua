--!strict
-- Assign to the https://hnrss.org/frontpage feed. The RSS comments element
-- links to the discussion. Both counts are in the description HTML.

local function count(html: string, label: string): number?
    -- Require a whole paragraph of decimal digits after the label.
    local digits = html:match("<p>%s*" .. label .. "%s*:%s*(%d+)%s*</p>")
    if digits and #digits <= 15 then -- Keep the integer exact in Luau.
        return tonumber(digits)
    end
    return nil
end

return {
    api_version = 1,
    name = "hackernews",
    hosts = {},
    fields = {
        points = {type = "number", label = "Points"},
        comments = {type = "number", label = "Comments"},
    },

    transform = function(_ctx: Context, entry: Entry): Entry
        local html = entry.content or ""
        -- Skip any story text before the discussion link.
        local start = html:find("<p>%s*Comments URL:")
        if start then
            html = html:sub(start)
        end
        entry.fields = {
            points = count(html, "Points"),
            comments = count(html, "#%s+Comments"),
        }
        return entry
    end,
}
