--!strict
-- AudioController: background music and the settings volume slider.
-- Synthetic benchmark fixture. Not a real game.

local SoundService = game:GetService("SoundService")
local Players = game:GetService("Players")

local player = Players.LocalPlayer
local settingsGui = player:WaitForChild("PlayerGui"):WaitForChild("Settings")
local slider = settingsGui:WaitForChild("MusicVolume") :: Frame

local musicGroup = SoundService:WaitForChild("Music") :: SoundGroup
local DEFAULT_MUSIC_VOLUME = 0.4

local function setVolume(value: number)
	musicGroup.Volume = math.clamp(value, 0, 1)
	player:SetAttribute("MusicVolume", musicGroup.Volume)
end

slider:GetAttributeChangedSignal("Value"):Connect(function()
	setVolume(slider:GetAttribute("Value") :: number)
end)

setVolume(DEFAULT_MUSIC_VOLUME)
