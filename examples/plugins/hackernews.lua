--!strict
-- fft plugin install examples/plugins/hackernews.lua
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
    description = "Add points and comment counts to Hacker News articles.",
    hosts = {},
    fields = {
        points = {type = "number", label = "Points"},
        comments = {type = "number", label = "Comments"},
    },

    transform = function(_ctx: Context, entry: Entry): Entry
        local html = entry.content or ""
        -- A story can quote another description. Skip past the last divider
        -- or discussion link, whichever comes later. Either can be absent.
        local start = 1
        for position in html:gmatch("<p>%s*Comments URL:()") do
            start = position
        end
        for position in html:gmatch("<hr%s*/?>()") do
            start = math.max(start, position)
        end
        local metadata = html:sub(start)
        local fields: {[string]: number | string | boolean} = {}
        local points = count(metadata, "Points")
        local comments = count(metadata, "#%s+Comments")
        if points ~= nil then
            fields.points = points
        end
        if comments ~= nil then
            fields.comments = comments
        end
        entry.fields = fields
        return entry
    end,
}
