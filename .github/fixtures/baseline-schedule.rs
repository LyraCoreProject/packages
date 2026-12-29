#[cfg(feature = "debug_reducers")]
mod package_schedule_fixture {
    use crate::{
        game_combat_event, game_creature_move_schedule, game_entity_motion,
        game_entity_motion_pending, game_levelup_event, game_motion_publish_schedule,
        game_spell_cast_event, game_spell_cooldown, game_spell_impact_event, game_xp_event,
    };
    use spacetimedb::{reducer, ReducerContext, Table};

    fn clear<T: Table>(table: &T) {
        for row in table.iter().collect::<Vec<_>>() {
            table.delete(row);
        }
    }

    // Drain retired event, motion and cooldown tables before the direct test upgrade.
    #[reducer]
    pub fn debug_prepare_playerbots_upgrade(ctx: &ReducerContext) -> Result<(), String> {
        crate::helpers::require_operator(ctx)?;
        clear(ctx.db.game_motion_publish_schedule());
        clear(ctx.db.game_entity_motion_pending());
        clear(ctx.db.game_entity_motion());
        clear(ctx.db.game_combat_event());
        clear(ctx.db.game_spell_cast_event());
        clear(ctx.db.game_spell_impact_event());
        clear(ctx.db.game_spell_cooldown());
        clear(ctx.db.game_xp_event());
        clear(ctx.db.game_levelup_event());
        Ok(())
    }

    #[reducer]
    pub fn debug_clear_schedule(ctx: &ReducerContext, table: String) -> Result<(), String> {
        crate::helpers::require_operator(ctx)?;
        if table != "game_creature_move_schedule" {
            return Err(format!("{table} is not a clearable baseline schedule"));
        }
        clear(ctx.db.game_creature_move_schedule());
        Ok(())
    }
}
