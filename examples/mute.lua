--!strict
-- A transform that filters: drops entries with any of the given words in the title.
--   fft transforms --all --set '[{"name":"mute","config":{"words":"football, crypto"}}]'

return {
    api_version = 1,
    name = "mute",
    hosts = {},
    config = {words = "string"}, -- Separated by commas

    transform = function(ctx: Context, entry: Entry): Entry?
        -- Any field can be missing. Pass entries on unless you are sure.
        local title = (entry.title or ""):lower()
        for part in ctx.config.words:lower():gmatch("[^,]+") do
            local word = part:match("^%s*(.-)%s*$") or ""
            -- The last argument turns off patterns. This also finds parts of words.
            if word ~= "" and title:find(word, 1, true) then
                ctx.log("Dropped an entry about " .. word)
                return nil
            end
        end
        return entry
    end,
}
