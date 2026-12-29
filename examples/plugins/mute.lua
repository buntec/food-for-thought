--!strict
-- fft plugin install examples/plugins/mute.lua
-- A transform that filters: drops entries with any of the given words in the title.
-- Dropping is permanent: fft won't store the entry again, even without this transform.
-- An existing article goes too once its publisher changes it, unless it is starred.
-- Try the words with fft plugin test FILE --feed ID first.
--
-- --set replaces the whole global list, so include the transforms from
-- fft transforms --all --json that you want to keep:
--   fft transforms --all --set '[{"name":"mute","config":{"words":"football, crypto"}}]'

return {
    api_version = 1,
    name = "mute",
    description = "Permanently drop articles with selected words in the title.",
    hosts = {},
    config = {words = "string"}, -- Separated by commas

    transform = function(ctx: Context, entry: Entry): Entry?
        -- Any field can be missing. Pass entries on unless you are sure.
        -- lower() only changes ASCII letters, so É and é count as different.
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
