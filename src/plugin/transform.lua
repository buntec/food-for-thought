--!strict
-- Try this on stored articles with fft plugin test FILE --feed ID.
return {
    api_version = 1,
    name = "NAME",
    hosts = {}, -- No HTTP access needed.

    transform = function(ctx: Context, entry: Entry): Entry?
        -- Return nil to drop an entry, or edit its fields and return it.
        ctx.log("Adding tag NAME")
        entry.tags = {"NAME"}
        return entry
    end,
}
