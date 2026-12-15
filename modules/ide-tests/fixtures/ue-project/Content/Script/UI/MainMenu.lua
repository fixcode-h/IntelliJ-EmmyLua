---@class UI_MainMenu : UUserWidget
local M = {}
local Util = require("Common.Util")

function M:Construct()
    local total = Util.Add(1, 2)
    self:RemoveFromParent()
    return total
end

return M
