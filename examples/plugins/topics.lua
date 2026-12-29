--!strict
-- fft plugin install examples/plugins/topics.lua
-- A transform that tags: adds a tag to entries with any of the given words in the title.
-- List it once per tag. --set replaces the whole global list, so include the
-- transforms from fft transforms --all --json that you want to keep:
--   fft transforms --all --set '[
--     {"name":"topics","config":{"tag":"travel","words":"ferry, train"}},
--     {"name":"topics","config":{"tag":"software","words":"release, beta"}}
--   ]'

return {
    api_version = 1,
    name = "topics",
    description = "Tag articles by words in the title.",
    hosts = {},
    config = {tag = "string", words = "string"}, -- Words separated by commas

    transform = function(ctx: Context, entry: Entry): Entry?
        local title = (entry.title or ""):lower()
        for part in ctx.config.words:lower():gmatch("[^,]+") do
            local word = part:match("^%s*(.-)%s*$") or ""
            if word ~= "" and title:find(word, 1, true) then
                entry.tags = {ctx.config.tag}
                break
            end
        end
        -- Return the entry you were given, so that its other fields stay as they are.
        return entry
    end,
}
