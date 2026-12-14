local StageCatalog = {}

local COURSES = {
	skybridge_sprint = {
		id = "skybridge_sprint",
		displayName = "Skybridge Sprint",
		parTimeSeconds = 45,
		rewardMultiplier = 1.0,
		startSpawn = { x = 0, y = 10, z = 0, yaw = 0 },
		checkpoints = {
			{ stage = 1, name = "Launch Arch", spawn = { x = 0, y = 12, z = 45, yaw = 0 } },
			{ stage = 2, name = "Windmill Beams", spawn = { x = 18, y = 18, z = 95, yaw = 15 } },
			{ stage = 3, name = "Cloud Spire", spawn = { x = 42, y = 26, z = 148, yaw = 30 } },
			{ stage = 4, name = "Summit Gate", spawn = { x = 60, y = 34, z = 205, yaw = 0 } },
		},
	},
	volcano_gauntlet = {
		id = "volcano_gauntlet",
		displayName = "Volcano Gauntlet",
		parTimeSeconds = 65,
		rewardMultiplier = 1.25,
		startSpawn = { x = -10, y = 8, z = 0, yaw = 0 },
		checkpoints = {
			{ stage = 1, name = "Basalt Steps", spawn = { x = -10, y = 11, z = 40, yaw = 0 } },
			{ stage = 2, name = "Magma Crossing", spawn = { x = 8, y = 15, z = 88, yaw = -10 } },
			{ stage = 3, name = "Obsidian Ledge", spawn = { x = 22, y = 22, z = 136, yaw = 0 } },
			{ stage = 4, name = "Ash Bridge", spawn = { x = 35, y = 29, z = 184, yaw = 20 } },
			{ stage = 5, name = "Caldera Rim", spawn = { x = 50, y = 38, z = 240, yaw = 0 } },
		},
	},
}

function StageCatalog.getCourse(courseId)
	return COURSES[courseId]
end

function StageCatalog.listCourseIds()
	local ids = {}
	for courseId in pairs(COURSES) do
		table.insert(ids, courseId)
	end
	table.sort(ids)
	return ids
end

function StageCatalog.getFinishStage(course)
	if not course or not course.checkpoints then
		return 0
	end
	return #course.checkpoints
end

function StageCatalog.getCheckpoint(course, stageIndex)
	if not course or not course.checkpoints then
		return nil
	end
	return course.checkpoints[stageIndex]
end

function StageCatalog.cloneTransform(transform, yOffset)
	return {
		x = transform.x,
		y = transform.y + (yOffset or 0),
		z = transform.z,
		yaw = transform.yaw,
	}
end

return StageCatalog
