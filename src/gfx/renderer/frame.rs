use super::*;

use crate::editor::UiActions;

/// Sortie de `Renderer::build_frame_ui` : l'UI construite pour cette frame, plus
/// ce que ses actions ont demandé et qui doit survivre au-delà de la
/// construction elle-même (`render` les lit après avoir aussi géré les passes
/// GPU). Cf. le plan de découpage (`docs/plan_decoupage_sim_step_et_render.md`,
/// lot 3.2.D).
struct FrameUiOutcome {
    full_output: Option<egui::FullOutput>,
    /// Bouton de fin de partie (« Rejouer »/« Niveau suivant ») cliqué ce tick.
    restart: bool,
    /// « Reprendre » du menu pause (mode player) cliqué ce tick.
    resume: bool,
    /// Actions réseau de l'overlay mode player (connexion/déconnexion) — le
    /// panneau multijoueur complet (`editor.run`) les traite déjà lui-même via
    /// `apply_editor_actions`, seul l'overlay mode player les remonte à part.
    player_net_actions: Option<UiActions>,
}

impl Renderer {
    pub fn render(&mut self, app: &mut AppState) {
        // 0. Acquérir la surface EN PREMIER. Si indisponible, on sort avant de lancer
        //    egui : sinon on jetterait le `textures_delta` de la frame (atlas de police),
        //    ce qui désynchronise le renderer egui (panic).
        let Some(surface) = self.surface.as_ref() else {
            return; // rendu headless : `render_scene_headless` est le chemin utilisé
        };
        use wgpu::CurrentSurfaceTexture as C;
        let frame = match surface.get_current_texture() {
            C::Success(t) | C::Suboptimal(t) => t,
            C::Outdated | C::Lost => {
                surface.configure(&self.device, &self.config);
                return;
            }
            C::Timeout | C::Occluded => return,
            C::Validation => {
                log::error!("surface validation error");
                return;
            }
        };
        let Some(window) = self.window.clone() else {
            return;
        };
        let Some(mut editor) = self.editor.take() else {
            return;
        };
        // Profiler GPU (Sprint 112) : n'écrit les timestamp queries que si le
        // panneau est ouvert **et** le device les supporte — cf. doc de `GpuProfiler`.
        //
        // Désactivé (2026-07-18, Phase 0 de `sprintoptimation3daudit10h.md`) : sur cette
        // machine (Metal, Apple M1), `read_gpu_pass_timings` ne revient jamais dans un
        // délai raisonnable dès que le Profiler est ouvert — chaque frame attend jusqu'au
        // timeout borné (1s, cf. sa doc), ce qui rend l'éditeur perçu comme figé tant que
        // le panneau reste ouvert. FPS/draw calls/`skinned_dropped` restent mesurables
        // sans cette fonctionnalité (non gatée par `gpu_profiling`, cf. plus bas) ; seul le
        // détail des temps GPU par passe (Ombres/Scène/HDR+Bloom/UI) est perdu. À
        // ré-investiguer avec un vrai débogueur GPU avant de réactiver.
        let gpu_profiling = false;

        // 1. Construire l'UI éditeur. En mode player : pas de panneaux, mais on
        //    dessine quand même les contrôles tactiles (joystick + boutons).
        let ui = self.build_frame_ui(app, &mut editor, &window);
        let full_output = ui.full_output;
        let restart = ui.restart;
        let resume = ui.resume;

        if let Some(actions) = ui.player_net_actions {
            if let Some((url, name, class, room, objective)) = actions.connect_to_server {
                app.connect_to_server_as(&url, &name, class, &room, objective);
            }
            if actions.disconnect_from_server {
                app.disconnect_from_server();
            }
            // Menu pause / boutons tactiles du mode Player (roadmap post-audit
            // UX 2026-09-04, 2.3 et 2.5).
            if actions.toggle_pause {
                app.toggle_pause();
            }
            // « Jouer à deux » / « Revenir en solo » du menu pause (plateformer 2D).
            if actions.toggle_coop {
                app.toggle_coop();
            }
            if actions.swap_gamepads {
                app.gamepad_swap_requested = true;
            }
            if actions.quit {
                app.request_quit();
            }
            // « Menu principal » (roadmap post-audit UX v2 2026-09-04, 1.5) :
            // on coupe la connexion, on relance la partie locale et on revient
            // à l'écran d'accueil, qui gèle le jeu (cf. plus bas).
            if actions.main_menu {
                app.disconnect_from_server();
                app.restart_game();
                app.welcome_pending = true;
            }
            // Bouton tactile de saut, vaincu (roadmap v2 1.9).
            if actions.cycle_spectate {
                app.cycle_spectate();
            }
            if let Some(v) = actions.mouse_sensitivity {
                app.set_mouse_sensitivity(v);
            }
            if let Some(v) = actions.reduce_shake {
                app.set_reduce_shake(v);
            }
            if let Some(v) = actions.render_quality {
                app.set_render_quality(v);
            }
            if let Some(kb) = &actions.keyboard_bindings {
                app.set_keyboard_bindings(kb);
            }
        }

        // Bouton de fin de partie : « Niveau suivant » uniquement pour la démo contrôleur
        // à niveaux ; sinon « Rejouer » — y compris une victoire par manches (zombies) ou
        // par ligne d'arrivée (course infinie/tour), qui doivent juste relancer la scène.
        // En ligne (roadmap post-audit UX v2 2026-09-04, 0.2), la manche est
        // celle du serveur : on lui demande une nouvelle manche
        // (`request_round_restart`) au lieu de relancer la scène locale — la
        // bannière tombe au `GameEvent::RoundStart` qu'il renvoie.
        if restart && !app.request_round_restart() {
            if app.has_won() && app.is_leveled_demo {
                app.next_level();
            } else {
                // Plateformer 2D : « Rejouer » après une victoire = nouvelle partie
                // (morts, chrono, tombes à zéro), pas une simple relance.
                if app.has_won() && app.scene.platformer.is_some() {
                    app.new_run();
                }
                app.restart_game();
            }
        }
        // « Reprendre » du menu pause (Phase J) : lève la pause sans autre effet
        // de bord — `restart` gère déjà son propre cas ci-dessus.
        if resume {
            app.paused = false;
        }

        // 2. Comportements (Play), sync GPU, push des uniforms.
        // Chronométré pour le bilan de perf périodique (cf. `log_perf_window`) :
        // départage les à-coups côté simulation (scripts/physique/réseau) des
        // à-coups côté rendu/présentation (le reste de la frame).
        // Écran d'accueil ouvert (roadmap post-audit UX v2 2026-09-04, 1.4) :
        // le jeu est gelé derrière (pas de monstres en mouvement ni de
        // chrono de vague) — la pause, que `advance_play` respecte déjà, sert
        // de gel ; elle se lève quand l'accueil se ferme. `paused` est aussi
        // ce qui fait basculer la boucle en `wait` (`is_active`), donc
        // l'accueil ne consomme pas un cœur à 60 Hz.
        if app.player {
            if app.welcome_pending {
                app.paused = true;
            } else if self.welcome_was_pending {
                app.paused = false;
            }
            self.welcome_was_pending = app.welcome_pending;
        }
        let sim_start = Instant::now();
        app.advance_play();
        app.note_sim_duration(sim_start.elapsed());
        // Une scène chargée en fond vient peut-être de remplacer l'actuelle :
        // reconstruire les meshes GPU importés depuis les nouvelles données.
        if app.take_imported_dirty() {
            self.imported_gpu.clear();
            // Le cache skinné est indexé par le même index d'import : sans ce
            // `clear`, `sync_imported` ajoutait les nouveaux meshes skinnés à la
            // suite des anciens, et tout objet animé de la nouvelle scène
            // dessinait le mesh de l'ancienne au même index (champignons de la
            // grotte à la place des roseaux de la démo rivière).
            self.imported_gpu_skinned.clear();
        }
        self.sync_objects(&app.scene);
        self.sync_imported(&app.scene);
        self.sync_textures(&app.scene);
        // Pixelisation du mode plateformer 2D : en Play (et en player) seulement —
        // l'édition reste nette. No-op tant que la valeur ne change pas.
        let pixel_scale = if app.playing || app.player {
            app.scene.platformer.map(|p| p.pixel_scale).unwrap_or(1)
        } else {
            1
        };
        self.set_pixel_scale(pixel_scale);

        // Aperçu mobile : restreint la vue 3D à un écran de téléphone (letterbox).
        // L'aspect caméra doit suivre ce rectangle (sinon l'image serait étirée).
        let sw = self.config.width as f32;
        let sh = self.config.height as f32;
        let (dx, dy, dw, dh) = if app.device_preview {
            // Base : région centrale (hors panneaux) remontée par l'éditeur ; sinon plein écran.
            let (bx, by, bw, bh) = app.view_rect_px;
            let (bx, by, bw, bh) = if bw > 1.0 && bh > 1.0 {
                (bx, by, bw, bh)
            } else {
                (0.0, 0.0, sw, sh)
            };
            // Le viewport GPU est en Y depuis le haut, comme les coordonnées egui : pas d'inversion.
            let (rx, ry, rw, rh) = crate::app::device_rect(bw, bh, app.device_portrait);
            (bx + rx, by + ry, rw, rh)
        } else {
            (0.0, 0.0, sw, sh)
        };
        app.camera.aspect = dw / dh.max(1.0);
        // Pixelisation + vue orthographique : la caméra se cale sur la grille des
        // gros pixels (cf. `OrbitCamera::snap`).
        app.camera.snap = if self.pixel_scale > 1 && app.camera.ortho_height > 0.0 {
            app.camera.ortho_height / (dh / self.pixel_scale as f32).max(1.0)
        } else {
            0.0
        };
        self.anim_time = self.anim_clock.elapsed().as_secs_f32();
        // Réflexion planaire (eau) : viewport et cible connus avant les uniforms.
        self.main_viewport = self.scaled_viewport((dx, dy, dw, dh));
        {
            let (iw, ih) = self.internal_size();
            self.ensure_reflection_target(&app.scene, (iw / 2).max(1), (ih / 2).max(1));
        }
        self.write_uniforms(app);
        // Skinning GPU : joint_buf entièrement rempli AVANT la passe (comme
        // les lignes de debug ci-dessous) — `queue.write_buffer` n'est pas ordonné avec
        // les draw calls d'un encoder pas encore soumis, donc rien de tout ça ne peut
        // être fait entre deux `draw_indexed` de la passe principale plus bas.
        // Offsets dans `self.skinned_offsets_scratch` (tampon réutilisé, audit perf).
        self.prepare_skinned_draws(&app.scene);

        // Préparer les lignes du gizmo + marqueurs de lumières (jamais en player/aperçu mobile).
        let gizmo_count = self.build_gizmo_geometry(app);

        // Debug drawing : segments accumulés pendant la frame (picking,
        // gameplay), dessinés une fois puis vidés — jamais persistants d'une frame à
        // l'autre, contrairement aux gizmos de manipulation ci-dessus.
        let debug_count = self.build_debug_geometry(app);

        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("encoder"),
            });

        if gpu_profiling && let Some(prof) = self.gpu_profiler.as_ref() {
            encoder.write_timestamp(&prof.query_set, 0);
        }

        // Nombre de draw calls réellement émis par les passes ombre + scène (les
        // boucles ci-dessous l'incrémentent à chaque `draw_indexed`) — remplace
        // l'ancienne estimation `2 × (plan + plan skinné)`, qui surcomptait les
        // statiques (batchés en plages d'instances, pas un draw par objet).
        let mut scene_draw_calls: u32 = self.render_shadow_pass(&mut encoder, app);
        if gpu_profiling && let Some(prof) = self.gpu_profiler.as_ref() {
            encoder.write_timestamp(&prof.query_set, 1);
        }

        scene_draw_calls += self.render_reflection_pass(&mut encoder, app);
        scene_draw_calls += self.render_main_pass(
            &mut encoder,
            app,
            (dx, dy, dw, dh),
            gizmo_count,
            debug_count,
        );
        if gpu_profiling && let Some(prof) = self.gpu_profiler.as_ref() {
            encoder.write_timestamp(&prof.query_set, 2);
        }

        // Bloom : passes de seuil/downsample/upsample sautées entièrement
        // si désactivé (opt-out mobile, `RenderQuality::bloom_enabled`) — pas seulement
        // neutralisées côté shader, un vrai gain de perf sur le palier visé.
        let bloom_intensity = if app.bloom_enabled && app.render_quality.bloom_enabled() {
            app.scene.sky.bloom_intensity
        } else {
            0.0
        };
        if bloom_intensity > 0.0 {
            self.render_bloom(&mut encoder, &self.hdr_view, &self.bloom_mip_views);
        }
        // Tone mapping : HDR → `view` (format d'affichage réel), avant l'UI
        // (l'UI egui reste en LDR, peinte par-dessus l'image déjà tonemappée).
        self.tonemap(
            &mut encoder,
            &self.hdr_view,
            &self.bloom_mip_views[0],
            bloom_intensity,
            &view,
        );
        if gpu_profiling && let Some(prof) = self.gpu_profiler.as_ref() {
            encoder.write_timestamp(&prof.query_set, 3);
        }

        // 3. Peindre l'UI egui par-dessus la scène (sauf en mode player).
        let extra = match full_output {
            Some(output) => editor.paint(
                &self.device,
                &self.queue,
                &mut encoder,
                &view,
                [self.config.width, self.config.height],
                output,
            ),
            None => Vec::new(),
        };
        self.editor = Some(editor);

        // Nombre de draw calls des passes ombre + scène (cf. doc de
        // `last_frame_draw_calls`, bloom/tonemap/UI/ciel/grille/gizmos ajoutent
        // quelques draws fixes non comptés ici) : compté sur les `draw_indexed`
        // réellement émis — l'ancienne estimation `2 × (plan + plan skinné)`
        // surcomptait les statiques (batchés) et devinait au lieu de mesurer.
        self.last_frame_draw_calls = scene_draw_calls;

        if gpu_profiling && let Some(prof) = self.gpu_profiler.as_ref() {
            encoder.write_timestamp(&prof.query_set, 4);
            encoder.resolve_query_set(&prof.query_set, 0..GPU_PROFILER_MARKS, &prof.resolve_buf, 0);
            let buf_size = u64::from(GPU_PROFILER_MARKS) * 8;
            encoder.copy_buffer_to_buffer(&prof.resolve_buf, 0, &prof.readback_buf, 0, buf_size);
        }

        self.queue
            .submit(extra.into_iter().chain(std::iter::once(encoder.finish())));
        if gpu_profiling {
            self.read_gpu_pass_timings();
        }
        frame.present();
    }

    /// Construit l'UI de la frame (overlay mode player, ou panneaux éditeur
    /// complets) et applique les actions qu'elle a produites — extrait tel
    /// quel de `render` (plan de découpage, lot 3.2.D), aucun changement de
    /// comportement. `game_time`/`score`/`lost`/`won`/`wave` sont calculés une
    /// fois avant l'appel mutant `app` (évite un conflit d'emprunt), comme dans
    /// `render` d'origine.
    fn build_frame_ui(
        &mut self,
        app: &mut AppState,
        editor: &mut Editor,
        window: &Window,
    ) -> FrameUiOutcome {
        let game_time = app.hud_timer();
        let score = app.score();
        let lost = app.is_lost();
        let won = app.has_won();
        let wave = app.wave;
        let deaths = app.deaths();
        let run_time = app.run_time();
        let hud_texts_owned = app.hud_texts.clone();
        let hud_texts = &hud_texts_owned;
        let mut restart = false;
        let mut resume = false;
        let mut player_net_actions = None;
        // Overlay joueur pour **toute** scène (roadmap post-audit UX v2
        // 2026-09-04, 1.1) — il n'existait que si `scene.mobile.any()` : un jeu
        // exporté sans contrôles tactiles n'avait ni accueil, ni pause, ni
        // pastille, ni aide, ni carte. Le stick et les boutons, eux, ne se
        // dessinent que si l'écran est tactile (`touch_ui_active`).
        let full_output = if app.player {
            {
                let touch_ui = app.touch_ui_active();
                let roster_held = app.roster_held;
                let displayed_health = app.displayed_health();
                let net_status = app.net_conn.net_status.clone();
                let net_connected = app.is_connected();
                let net_hud = app.net_hud_info();
                let welcome_error = app.welcome_error.clone();
                let weapon_label = app.selected_weapon_label();
                let ability = app.ability_hud();
                let view_proj = app.camera.view_proj();
                let world_labels = app.world_health_labels();
                let defeated = app.is_locally_defeated();
                let kills = app.displayed_kill_count();
                let assists = app.displayed_assist_count();
                let weapon_inventory = app.ranged_weapon_display_info();
                let selected_weapon = app.selected_weapon();
                let item_inventory = app.inventory_items().to_vec();
                let roster = app.multiplayer_roster();
                let ally_marker = app
                    .nearest_downed_ally_position()
                    .map(|p| (app.camera.view_proj(), p));
                let minimap = app.minimap_data();
                let spectating = app.spectate_target().map(|(n, _)| n);
                let (output, actions) = editor.run_player_overlay(
                    window,
                    &app.scene,
                    &mut app.input_state,
                    app.device_preview,
                    app.device_portrait,
                    displayed_health,
                    app.fx.damage_flash,
                    app.fx.ally_down_flash,
                    ally_marker,
                    app.fx.palier_flash,
                    app.fx.palier_level,
                    game_time,
                    score,
                    lost,
                    won,
                    wave,
                    deaths,
                    run_time,
                    hud_texts,
                    &mut restart,
                    app.paused,
                    &mut resume,
                    &net_status,
                    net_connected,
                    net_hud,
                    weapon_label,
                    ability,
                    view_proj,
                    &world_labels,
                    defeated,
                    app.death_cause,
                    kills,
                    assists,
                    &weapon_inventory,
                    selected_weapon,
                    &item_inventory,
                    &roster,
                    app.round_summary.as_deref(),
                    app.round_summary_won,
                    app.round_contract_label,
                    app.fx.wave_banner_flash,
                    app.fx.wave_banner_wave,
                    &minimap,
                    app.locale,
                    &mut app.welcome_pending,
                    welcome_error.as_deref(),
                    spectating.as_deref(),
                    touch_ui,
                    roster_held,
                    app.safe_insets_px,
                    &app.gamepad_hud,
                );
                if let Some(i) = actions.select_weapon {
                    app.select_weapon(i);
                }
                if let Some(kind) = actions.use_item {
                    app.use_item(kind);
                }
                for action in &actions.hud_clicks {
                    app.push_hud_event(action);
                }
                player_net_actions = Some(actions);
                Some(output)
            }
        } else {
            // Ouverture de projet en thread de fond terminée (roadmap
            // post-audit UX v2 2026-09-04, 6.1) : même suite qu'après
            // `open_project` — récents, journal, ou modale d'erreur (3.8).
            if let Some(outcome) = app.take_project_open_outcome() {
                match outcome {
                    Ok(count) => {
                        if let Some(project) = &app.current_project {
                            editor.note_recent_project(&project.name, &project.root);
                            log::info!("Projet « {} » ouvert ({count} objets)", project.name);
                        }
                    }
                    Err((dir, e)) => {
                        let msg = format!(
                            "Le projet n'a pas pu être ouvert.\n\n{}\n\n{e}",
                            dir.display()
                        );
                        log::error!("Ouverture du projet échouée : {e}");
                        editor.set_open_error(msg);
                    }
                }
            }
            let (gpu_pass_timings_ms, gpu_draw_calls) = self.gpu_profiler_info();
            let save_target = app.save_target();
            let suggested_save_name = app.suggested_save_name();
            let shortcut = app.pending_shortcut.take();
            let spectating = app.spectate_target().map(|(n, _)| n);
            let status = crate::editor::StatusInfo {
                fps: app.fps(),
                backend: &self.backend,
                ai_busy: app.ai.ai_busy,
                grid: app.show_grid,
                snap: app.snap,
                debug_view: app.debug_view,
                gpu_pass_timings_ms,
                gpu_draw_calls,
                skinned_dropped: self.skinned_dropped_count(),
                project_name: app.current_project.as_ref().map(|p| p.name.as_str()),
                save_target: save_target.as_deref(),
                suggested_save_name: &suggested_save_name,
                scene_dirty: app.scene_dirty,
                script_errors: &app.script_errors,
                context_menu_request: std::mem::take(&mut app.context_menu_request),
                has_undo: app.has_undo(),
                has_redo: app.has_redo(),
                has_clipboard: app.has_clipboard(),
                busy: app.busy_label(),
                autosave_age_secs: app.autosave_age_secs(),
            };
            let net_status = app.net_conn.net_status.clone();
            let net_connected = app.is_connected();
            let has_firebase_account = app.has_firebase_account();
            let weapon_label = app.selected_weapon_label();
            let ability = app.ability_hud();
            let view_proj = app.camera.view_proj();
            let world_labels = app.world_health_labels();
            let defeated = app.is_locally_defeated();
            let kills = app.displayed_kill_count();
            let assists = app.displayed_assist_count();
            let weapon_inventory = app.ranged_weapon_display_info();
            let selected_weapon = app.selected_weapon();
            let item_inventory = app.inventory_items().to_vec();
            let roster = app.multiplayer_roster();
            let minimap = app.minimap_data();
            let ally_marker = app
                .nearest_downed_ally_position()
                .map(|p| (app.camera.view_proj(), p));
            // Détection d'édition de champs UI (Inspecteur…) pour le drapeau
            // « scène modifiée » : les widgets egui mutent la scène directement,
            // sans passer par `push_undo` — on compare une empreinte des parties
            // éditables juste avant/après la construction de l'UI de la frame.
            let ui_fingerprint_before = app.ui_scene_fingerprint();
            // État d'avant l'UI, pour rendre annulables les éditions par widgets
            // (roadmap post-audit UX 2026-09-04, 5.1) — hors Play, où tout est
            // écrasé au Stop de toute façon.
            let pre_ui_snapshot =
                (!app.playing).then(|| crate::app::SceneSnapshot::capture(&app.scene));
            let (full_output, actions) = editor.run(
                window,
                &mut app.scene,
                &mut app.selection,
                &mut app.selected,
                &mut app.selected_light,
                &mut app.playing,
                &mut app.paused,
                &mut app.time_scale,
                &mut app.gizmo_mode,
                &mut app.input_state,
                &mut app.device_preview,
                &mut app.device_portrait,
                &mut app.view_rect_px,
                app.hud_health,
                app.fx.damage_flash,
                app.fx.ally_down_flash,
                ally_marker,
                app.fx.palier_flash,
                app.fx.palier_level,
                game_time,
                score,
                lost,
                won,
                wave,
                deaths,
                run_time,
                hud_texts,
                status,
                &net_status,
                net_connected,
                &app.net_panels.chat_messages,
                has_firebase_account,
                &app.net_panels.leaderboard,
                &app.net_panels.online_players,
                weapon_label,
                ability,
                view_proj,
                &world_labels,
                defeated,
                app.death_cause,
                kills,
                assists,
                &weapon_inventory,
                selected_weapon,
                &item_inventory,
                &roster,
                app.round_summary.as_deref(),
                app.round_summary_won,
                app.round_contract_label,
                app.fx.wave_banner_flash,
                app.fx.wave_banner_wave,
                &minimap,
                app.locale,
                app.confirm_quit,
                app.current_project.is_some(),
                app.confirm_close_project,
                app.pending_autosave_recovery.as_deref(),
                shortcut,
                spectating.as_deref(),
                &mut app.editor_welcome_pending,
            );
            apply_editor_actions(
                app,
                editor,
                actions,
                ui_fingerprint_before,
                pre_ui_snapshot,
                &mut restart,
            );
            Some(full_output)
        };
        FrameUiOutcome {
            full_output,
            restart,
            resume,
            player_net_actions,
        }
    }

    /// Passes de profondeur (carte d'ombre en cascade, analyse comparative
    /// 2026-09-04) : une passe par cascade, chacune dans sa couche du tableau
    /// (`shadow_layer_views[c]`) avec sa propre view-projection de lumière
    /// (`cascade_bind_groups[c]`). Dessine `draw_plan` (statiques opaques, groupés
    /// par mesh) puis les objets skinnés. Partagée par `render` et
    /// `render_scene_headless` (goldens) — un seul code pour les deux chemins.
    /// Renvoie le nombre de `draw_indexed` réellement émis (toutes cascades).
    pub(super) fn render_shadow_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        app: &AppState,
    ) -> u32 {
        let mut scene_draw_calls = 0;
        for (layer_view, cascade_bg) in self
            .shadow_layer_views
            .iter()
            .zip(&self.cascade_bind_groups)
        {
            let mut spass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("shadow_pass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: layer_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            spass.set_pipeline(&self.shadow_pipeline);
            spass.set_bind_group(0, cascade_bg, &[]);
            spass.set_bind_group(1, &self.models_bind_group, &[]);
            scene_draw_calls += self.draw_shadow_statics(&mut spass, app);
            // Objets skinnés dans la carte d'ombre (audit du 17 juillet 2026) :
            // pipeline dédié profondeur seule + skinning, cf. `draw_skinned_shadows`.
            scene_draw_calls += self.draw_skinned_shadows(
                &mut spass,
                &app.scene,
                &self.skinned_offsets_scratch,
                cascade_bg,
            );
        }
        scene_draw_calls
    }

    /// Statiques opaques de `draw_plan` dans une passe d'ombre déjà configurée :
    /// rend les objets hors champ (pas de frustum culling — une ombre vient
    /// souvent de hors champ), mais **ignore les objets invisibles** (ex. pièce
    /// ramassée) pour ne pas laisser d'ombre fantôme. Groupé par mesh, scindé en
    /// plages de visibles consécutifs.
    fn draw_shadow_statics<'p>(&'p self, spass: &mut wgpu::RenderPass<'p>, app: &AppState) -> u32 {
        let mut draws = 0;
        let plan = &self.draw_plan;
        let objs = &app.scene.objects;
        let mut i = 0;
        while i < plan.len() {
            let mi = plan[i].mesh;
            let mut j = i + 1;
            while j < plan.len() && plan[j].mesh == mi {
                j += 1;
            }
            if let Some(mesh) = self.resolve_mesh(mi) {
                spass.set_vertex_buffer(0, mesh.vertex_buf.slice(..));
                spass.set_index_buffer(mesh.index_buf.slice(..), wgpu::IndexFormat::Uint32);
                let mut k = i;
                while k < j {
                    if !objs[plan[k].obj].visible {
                        k += 1;
                        continue;
                    }
                    let run = k;
                    while k < j && objs[plan[k].obj].visible {
                        k += 1;
                    }
                    spass.draw_indexed(0..mesh.num_indices, 0, run as u32..k as u32);
                    draws += 1;
                }
            }
            i = j;
        }
        draws
    }

    /// Rendu instancié des statiques opaques de `draw_plan` dans une passe
    /// principale déjà configurée (pipeline, groupes 0/1/2 posés par l'appelant) :
    /// un draw par lot (mesh+texture), scindé en sous-plages d'instances visibles
    /// consécutives (frustum culling). Partagé par `render_main_pass` et le chemin
    /// headless.
    pub(super) fn draw_static_instanced<'p>(
        &'p self,
        pass: &mut wgpu::RenderPass<'p>,
        app: &AppState,
    ) -> u32 {
        let mut draws = 0;
        let plan = &self.draw_plan;
        let objs = &app.scene.objects;
        let mut i = 0;
        while i < plan.len() {
            let mi = plan[i].mesh;
            let tex_key = &objs[plan[i].obj].texture;
            let mut group_end = i + 1;
            while group_end < plan.len()
                && plan[group_end].mesh == mi
                && &objs[plan[group_end].obj].texture == tex_key
            {
                group_end += 1;
            }
            if let Some(mesh) = self.resolve_mesh(mi) {
                let tex = self
                    .textures
                    .get(tex_key)
                    .unwrap_or_else(|| &self.textures[""]);
                pass.set_bind_group(3, tex, &[]);
                pass.set_vertex_buffer(0, mesh.vertex_buf.slice(..));
                pass.set_index_buffer(mesh.index_buf.slice(..), wgpu::IndexFormat::Uint32);
                let mut k = i;
                while k < group_end {
                    if !plan[k].visible {
                        k += 1;
                        continue;
                    }
                    let run = k;
                    while k < group_end && plan[k].visible {
                        k += 1;
                    }
                    pass.draw_indexed(0..mesh.num_indices, 0, run as u32..k as u32);
                    draws += 1;
                }
            }
            i = group_end;
        }
        draws
    }

    /// Passe transparente (analyse comparative 2026-09-04) : les objets
    /// `opacity < 1` de `draw_plan_transparent`, déjà triés du plus loin au plus
    /// près par `write_uniforms`, un draw chacun avec `transparent_pipeline`
    /// (mélange alpha, profondeur lue mais jamais écrite). Appelée en **dernier**
    /// dans la passe principale, après opaques et skinnés, pour que le mélange
    /// se fasse sur une image déjà complète.
    pub(super) fn draw_transparent_objects<'p>(
        &'p self,
        pass: &mut wgpu::RenderPass<'p>,
        app: &AppState,
    ) -> u32 {
        if self.draw_plan_transparent.is_empty() {
            return 0;
        }
        let mut draws = 0;
        pass.set_pipeline(self.mv_or(|m| &m.transparent_pipeline, &self.transparent_pipeline));
        pass.set_bind_group(0, self.scene_camera_bg(), &[]);
        pass.set_bind_group(1, &self.models_bind_group, &[]);
        pass.set_bind_group(2, &self.shadow_bind_group, &[]);
        for draw in &self.draw_plan_transparent {
            let Some(mesh) = self.resolve_mesh(draw.mesh) else {
                continue;
            };
            let obj = &app.scene.objects[draw.obj];
            // Surface d'eau : la texture de réflexion planaire prend la place de
            // l'albédo (groupe 3) — le shader d'eau la lit en coordonnées écran.
            let reflection = match (&self.reflection, obj.water) {
                (Some(r), Some(_)) if self.reflection_active => Some(&r.tex_bind_group),
                _ => None,
            };
            let tex = reflection.unwrap_or_else(|| {
                self.textures
                    .get(&obj.texture)
                    .unwrap_or_else(|| &self.textures[""])
            });
            pass.set_bind_group(3, tex, &[]);
            pass.set_vertex_buffer(0, mesh.vertex_buf.slice(..));
            pass.set_index_buffer(mesh.index_buf.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..mesh.num_indices, 0, draw.instance..draw.instance + 1);
            draws += 1;
        }
        draws
    }

    /// Particules (Sprint 132) : billboards toujours face caméra, déjà triés du
    /// plus loin au plus près par `write_uniforms` (`particle_scratch`). Une
    /// seule instance dessinée (6 sommets tirés du vertex shader, aucun vertex
    /// buffer) : pas de mesh, pas de texture — pipeline/bind groups dédiés.
    /// Appelée en tout dernier de la passe principale, après les objets
    /// transparents, pour que le mélange se fasse sur une image déjà complète.
    pub(super) fn draw_particles<'p>(&'p self, pass: &mut wgpu::RenderPass<'p>) -> u32 {
        if self.particle_scratch.is_empty() {
            return 0;
        }
        pass.set_pipeline(self.mv_or(|m| &m.particle_pipeline, &self.particle_pipeline));
        pass.set_bind_group(0, self.scene_camera_bg(), &[]);
        pass.set_bind_group(1, &self.particle_bind_group, &[]);
        pass.draw(0..6, 0..self.particle_scratch.len() as u32);
        1
    }

    /// Viewport exprimé dans la cible HDR, plus petite que la surface quand la
    /// pixelisation est active (cf. `set_pixel_scale`) ; borné à la cible pour
    /// qu'un arrondi ne fasse jamais déborder le scissor (erreur de validation wgpu).
    pub(super) fn scaled_viewport(
        &self,
        (dx, dy, dw, dh): (f32, f32, f32, f32),
    ) -> (f32, f32, f32, f32) {
        let k = self.pixel_scale.max(1) as f32;
        let (tw, th) = self.internal_size();
        let (tw, th) = (tw as f32, th as f32);
        let x = (dx / k).clamp(0.0, tw);
        let y = (dy / k).clamp(0.0, th);
        let w = (dw / k).clamp(1.0, (tw - x).max(1.0));
        let h = (dh / k).clamp(1.0, (th - y).max(1.0));
        (x, y, w, h)
    }

    /// Passe de réflexion planaire (eau, cf. `ReflectionTarget`) : ciel + opaques
    /// statiques + skinnés redessinés depuis la caméra miroir dans la cible
    /// demi-résolution, sans grille/gizmos/translucides. Rien si la scène n'a pas
    /// de plan d'eau (`reflection_active`). Les fragments sous le plan d'eau
    /// sont rejetés par le shader (`extra3.y`), pour ne pas refléter le lit.
    pub(super) fn render_reflection_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        app: &AppState,
    ) -> u32 {
        let Some(r) = self.reflection.as_ref() else {
            return 0;
        };
        if !self.reflection_active {
            return 0;
        }
        let mut draws = 0;
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("reflection_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: r.msaa_view.as_ref().unwrap_or(&r.view),
                resolve_target: r.msaa_view.as_ref().map(|_| &r.view),
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &r.depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_viewport(0.0, 0.0, r.width as f32, r.height as f32, 0.0, 1.0);
        pass.set_pipeline(&self.sky_pipeline);
        pass.set_bind_group(0, &r.bind_group, &[]);
        pass.draw(0..3, 0..1);
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &r.bind_group, &[]);
        pass.set_bind_group(2, &self.shadow_bind_group, &[]);
        pass.set_bind_group(1, &self.models_bind_group, &[]);
        draws += self.draw_static_instanced(&mut pass, app);
        draws += self.draw_skinned_objects(
            &mut pass,
            &app.scene,
            &self.skinned_offsets_scratch,
            &r.bind_group,
        );
        draws
    }

    /// Passe principale (ciel, grille, objets statiques instanciés, gizmos,
    /// debug, objets skinnés) — dessine dans `hdr_view` (HDR_FORMAT), jamais
    /// directement dans la surface d'affichage : `self.tonemap()` fait le
    /// dernier maillon vers le format d'affichage, après cette passe. Renvoie
    /// le nombre de `draw_indexed` réellement émis (objets statiques + skinnés
    /// seulement, pas le ciel/la grille/les gizmos — mêmes conventions que
    /// `render_shadow_pass`). Extrait de `render` tel quel (plan de découpage,
    /// lot 3.2.F), aucun changement de comportement — vérifié par les goldens.
    fn render_main_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        app: &AppState,
        (dx, dy, dw, dh): (f32, f32, f32, f32),
        gizmo_count: u32,
        debug_count: u32,
    ) -> u32 {
        let mut scene_draw_calls = 0;
        let (dx, dy, dw, dh) = self.scaled_viewport((dx, dy, dw, dh));
        // Si le MSAA est actif (`msaa_color_view`), la passe dessine dans la cible
        // multi-échantillonnée et se résout vers `hdr_view` (`resolve_target`) —
        // sinon comportement inchangé.
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("main_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: self.msaa_color_view.as_ref().unwrap_or(&self.hdr_view),
                resolve_target: self.msaa_color_view.as_ref().map(|_| &self.hdr_view),
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 0.07,
                        g: 0.08,
                        b: 0.1,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });

        // Aperçu mobile : la scène ne se dessine que dans le rectangle « téléphone ».
        // (Le clear remplit toute la surface → bandes sombres autour = letterbox.)
        pass.set_viewport(dx, dy, dw, dh, 0.0, 1.0);
        pass.set_scissor_rect(dx as u32, dy as u32, dw as u32, dh as u32);

        // Ciel : dessiné en premier, derrière tout le reste.
        pass.set_pipeline(&self.sky_pipeline);
        pass.set_bind_group(0, &self.camera_bind_group, &[]);
        pass.draw(0..3, 0..1);

        // Grille de référence au sol (depth-testée), en mode édition uniquement.
        if app.show_grid && !app.player && !app.device_preview {
            pass.set_pipeline(&self.grid_pipeline);
            pass.set_bind_group(0, &self.camera_bind_group, &[]);
            pass.set_vertex_buffer(0, self.grid_vbuf.slice(..));
            pass.draw(0..self.grid_count, 0..1);
        }

        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.camera_bind_group, &[]);
        pass.set_bind_group(2, &self.shadow_bind_group, &[]);
        pass.set_bind_group(1, &self.models_bind_group, &[]);

        // Rendu instancié des statiques opaques (cf. `draw_static_instanced`).
        scene_draw_calls += self.draw_static_instanced(&mut pass, app);

        // Gizmo de l'objet sélectionné, par-dessus.
        if gizmo_count > 0 {
            pass.set_pipeline(&self.gizmo_pipeline);
            pass.set_bind_group(0, &self.camera_bind_group, &[]);
            pass.set_vertex_buffer(0, self.gizmo_vbuf.slice(..));
            pass.draw(0..gizmo_count, 0..1);
        }

        // Debug drawing : même pipeline lignes, buffer dédié.
        if debug_count > 0 {
            pass.set_pipeline(&self.gizmo_pipeline);
            pass.set_bind_group(0, &self.camera_bind_group, &[]);
            pass.set_vertex_buffer(0, self.debug_vbuf.slice(..));
            pass.draw(0..debug_count, 0..1);
        }

        // Objets skinnés : un draw individuel par objet, palettes déjà
        // envoyées au GPU par `prepare_skinned_draws` avant cette passe.
        scene_draw_calls += self.draw_skinned_objects(
            &mut pass,
            &app.scene,
            &self.skinned_offsets_scratch,
            &self.camera_bind_group,
        );
        // Translucides en dernier (mélange sur l'image complète).
        scene_draw_calls += self.draw_transparent_objects(&mut pass, app);
        // Particules tout en dernier (Sprint 132) : après les objets
        // transparents, pour se mélanger sur une image déjà complète.
        scene_draw_calls += self.draw_particles(&mut pass);
        scene_draw_calls
    }

    /// Construit et pousse dans `self.gizmo_vbuf` la géométrie des gizmos
    /// (marqueurs de lumières, caméra de jeu, gizmo de manipulation) — jamais en
    /// mode player ni en aperçu mobile. Renvoie le nombre de sommets à dessiner
    /// (lu par `render` pour la passe principale). Extrait de `render` tel quel
    /// (plan de découpage, `docs/plan_decoupage_sim_step_et_render.md`, lot
    /// 3.2.A), aucun changement de comportement.
    fn build_gizmo_geometry(&self, app: &AppState) -> u32 {
        if app.player || app.device_preview {
            return 0;
        }
        let mut verts: Vec<GizmoVertex> = Vec::new();
        // Marqueur en croix 3D à chaque lumière ponctuelle, teinté par sa couleur.
        for pl in &app.scene.point_lights {
            let c = pl.position;
            let col = pl.color;
            let s = 0.3;
            for axis in 0..3 {
                let d = axis_dir(axis) * s;
                verts.push(GizmoVertex {
                    position: [c[0] - d.x, c[1] - d.y, c[2] - d.z],
                    color: col,
                });
                verts.push(GizmoVertex {
                    position: [c[0] + d.x, c[1] + d.y, c[2] + d.z],
                    color: col,
                });
            }
            // Spot : ligne depuis la lumière le long du cône (visualise l'orientation).
            if pl.spot_angle > 0.0 {
                let dir = glam::Vec3::from_array(pl.spot_dir);
                let dir = if dir.length_squared() > 1e-6 {
                    dir.normalize()
                } else {
                    glam::Vec3::NEG_Y
                };
                let end = glam::Vec3::from_array(c) + dir * (pl.range * 0.4).max(0.5);
                verts.push(GizmoVertex {
                    position: c,
                    color: col,
                });
                verts.push(GizmoVertex {
                    position: end.to_array(),
                    color: col,
                });
            }
        }
        // Marqueur cyan à la position de la caméra de jeu (si définie).
        if let Some(gc) = app.scene.game_camera {
            let pitch = gc.pitch.clamp(-1.54, 1.54);
            let eye = glam::Vec3::from_array(gc.target)
                + glam::Vec3::new(
                    gc.distance * pitch.cos() * gc.yaw.sin(),
                    gc.distance * pitch.sin(),
                    gc.distance * pitch.cos() * gc.yaw.cos(),
                );
            let col = [0.2, 0.85, 0.95];
            let s = 0.4;
            for axis in 0..3 {
                let d = axis_dir(axis) * s;
                verts.push(GizmoVertex {
                    position: [eye.x - d.x, eye.y - d.y, eye.z - d.z],
                    color: col,
                });
                verts.push(GizmoVertex {
                    position: [eye.x + d.x, eye.y + d.y, eye.z + d.z],
                    color: col,
                });
            }
        }
        // Gizmo de translation d'une lumière sélectionnée (3 axes colorés).
        if let Some(li) = app.selected_light
            && !app.gizmo_mode.is_nav()
            && let Some(pl) = app.scene.point_lights.get(li)
        {
            let o = glam::Vec3::from_array(pl.position);
            let colors = [[0.9, 0.25, 0.25], [0.25, 0.9, 0.3], [0.3, 0.45, 1.0]];
            for (axis, color) in colors.iter().enumerate() {
                let end = o + axis_dir(axis) * GIZMO_LEN;
                verts.push(GizmoVertex {
                    position: o.to_array(),
                    color: *color,
                });
                verts.push(GizmoVertex {
                    position: end.to_array(),
                    color: *color,
                });
            }
        }
        // Gizmo de manipulation de l'objet sélectionné (aucun en outil de
        // navigation : Main/Orbite/Loupe n'éditent pas).
        if let Some(sel) = app.selection
            && !app.gizmo_mode.is_nav()
        {
            let o = app.scene.objects[sel].transform.position;
            let colors = [[0.9, 0.25, 0.25], [0.25, 0.9, 0.3], [0.3, 0.45, 1.0]];
            match app.gizmo_mode {
                // Déplacer / Redimensionner : 3 segments d'axe.
                GizmoMode::Translate | GizmoMode::Scale => {
                    for (axis, color) in colors.iter().enumerate() {
                        let end = o + axis_dir(axis) * GIZMO_LEN;
                        verts.push(GizmoVertex {
                            position: o.to_array(),
                            color: *color,
                        });
                        verts.push(GizmoVertex {
                            position: end.to_array(),
                            color: *color,
                        });
                    }
                }
                // Tourner : 3 anneaux (un par axe).
                GizmoMode::Rotate => {
                    const N: usize = RING_SEGMENTS;
                    for (axis, color) in colors.iter().enumerate() {
                        let (u, w) = axis_basis(axis_dir(axis));
                        for j in 0..N {
                            let a0 = std::f32::consts::TAU * j as f32 / N as f32;
                            let a1 = std::f32::consts::TAU * (j + 1) as f32 / N as f32;
                            let p0 = o + (u * a0.cos() + w * a0.sin()) * GIZMO_LEN;
                            let p1 = o + (u * a1.cos() + w * a1.sin()) * GIZMO_LEN;
                            verts.push(GizmoVertex {
                                position: p0.to_array(),
                                color: *color,
                            });
                            verts.push(GizmoVertex {
                                position: p1.to_array(),
                                color: *color,
                            });
                        }
                    }
                }
                // Navigation (Main/Orbite/Loupe) : filtrée par le garde
                // `is_nav()` ci-dessus, rien à dessiner.
                GizmoMode::Pan | GizmoMode::Orbit | GizmoMode::Zoom => {}
            }
        }
        self.queue
            .write_buffer(&self.gizmo_vbuf, 0, bytemuck::cast_slice(&verts));
        verts.len() as u32
    }

    /// Pousse dans `self.debug_vbuf` les segments de debug accumulés pendant la
    /// frame (picking, gameplay) et vide `app.debug_lines` — jamais persistants
    /// d'une frame à l'autre, contrairement aux gizmos de manipulation. Renvoie
    /// le nombre de sommets à dessiner. Extrait de `render` tel quel (plan de
    /// découpage, lot 3.2.B), aucun changement de comportement.
    fn build_debug_geometry(&mut self, app: &mut AppState) -> u32 {
        let verts: Vec<GizmoVertex> = app
            .debug_lines
            .iter()
            .flat_map(|&(a, b, color)| {
                [
                    GizmoVertex {
                        position: a.to_array(),
                        color,
                    },
                    GizmoVertex {
                        position: b.to_array(),
                        color,
                    },
                ]
            })
            .collect();
        app.debug_lines.clear();
        if !verts.is_empty() {
            self.ensure_debug_capacity(verts.len());
            self.queue
                .write_buffer(&self.debug_vbuf, 0, bytemuck::cast_slice(&verts));
        }
        verts.len() as u32
    }
}

/// Traduit chaque action de l'UI éditeur (`UiActions`, produites par
/// `Editor::run`) en appel `AppState`/`Editor` correspondant. Fonction libre
/// (aucun accès à `Renderer` lui-même) : extraction pure de `render`, aucune
/// logique nouvelle (plan de découpage, `docs/plan_decoupage_sim_step_et_
/// render.md`, lot 3.2.C). `restart` est un paramètre de sortie plutôt qu'une
/// valeur de retour : `render` le lit après avoir aussi traité
/// `player_net_actions`, pas seulement à la sortie de cette fonction.
fn apply_editor_actions(
    app: &mut AppState,
    editor: &mut Editor,
    mut actions: UiActions,
    ui_fingerprint_before: String,
    pre_ui_snapshot: Option<crate::app::SceneSnapshot>,
    restart: &mut bool,
) {
    if app.ui_scene_fingerprint() != ui_fingerprint_before {
        // En Play (pas d'instantané) : rien à marquer, les objets sont
        // restaurés au Stop et les réglages de scène édités en pause y sont
        // détectés par `on_play_stopped` (roadmap post-audit UX v2
        // 2026-09-04, 3.4 — avant, chaque frame de Play posait « • »).
        if let Some(before) = pre_ui_snapshot {
            app.push_ui_edit_undo(before);
        }
    } else {
        app.end_ui_edit();
    }
    // Changements de scène (Ouvrir, Ouvrir un projet, Nouveau projet, Démos,
    // scène vide) : un seul chemin, gardé par la modale « modifications non
    // sauvegardées » (roadmap post-audit UX 2026-09-04, 1.5).
    if actions.switch_cancel {
        editor.pending_switch = None;
    }
    if actions.switch_discard
        && let Some(switch) = editor.pending_switch.take()
    {
        perform_scene_switch(app, editor, switch);
    }
    if actions.switch_save {
        let had_target = app.save_target().is_some();
        app.save();
        // `save` ne baisse `scene_dirty` que sur succès : en cas d'échec on
        // garde la scène courante (et la modale disparaît, l'erreur est en toast).
        // Sans fichier lié (roadmap 3.2), `save` ouvre « Enregistrer sous… » à
        // la frame suivante : le changement reste en attente et repart dès que
        // `save_path` a réussi (cf. plus bas).
        if !app.scene_dirty {
            if let Some(switch) = editor.pending_switch.take() {
                perform_scene_switch(app, editor, switch);
            }
        } else if had_target {
            editor.pending_switch = None;
        }
    }
    if let Some(switch) = actions.take_scene_switch() {
        if app.scene_dirty && !app.player {
            editor.pending_switch = Some(switch);
        } else {
            perform_scene_switch(app, editor, switch);
        }
    }
    if let Some(kind) = actions.use_item {
        app.use_item(kind);
    }
    if let Some(i) = actions.select_weapon {
        app.select_weapon(i);
    }
    for action in &actions.hud_clicks {
        app.push_hud_event(action);
    }
    if actions.save {
        app.save();
    }
    if let Some(path) = actions.save_path {
        app.save_to(&path);
        // « Enregistrer sous… » demandé par une modale (changement de scène ou
        // Quitter sans fichier lié, roadmap 3.2) : l'action attendue reprend
        // une fois le fichier écrit.
        if !app.scene_dirty {
            if let Some(switch) = editor.pending_switch.take() {
                perform_scene_switch(app, editor, switch);
            }
            if app.confirm_quit {
                app.confirm_quit = false;
                app.should_quit = true;
            }
        }
    }
    if actions.close_project {
        app.request_close_project();
    }
    // Réponses à la modale « modifications non sauvegardées » de
    // fermeture de projet (Sprint 4) — mêmes noms que la modale de
    // Quitter, cf. plus bas.
    if actions.close_project_cancel {
        app.confirm_close_project = false;
    }
    if actions.close_project_discard {
        app.close_project();
    }
    if actions.close_project_save {
        if let Some(project) = app.current_project.clone() {
            let path = project.main_scene_path.to_string_lossy().into_owned();
            app.save_to(&path);
            // `save_to` ne baisse `scene_dirty` que sur succès : en cas
            // d'échec, on reste ouvert plutôt que de fermer en perdant
            // la scène — même garde que `quit_save`.
            if !app.scene_dirty {
                app.close_project();
            }
        } else {
            app.confirm_close_project = false;
        }
    }
    if actions.duplicate_project {
        // Thread de fond + « Duplication de X… » (roadmap 6.1) ; le résultat
        // est journalisé par `poll_imports`.
        app.duplicate_project_async();
    }
    if actions.reveal_project_in_finder
        && let Some(project) = &app.current_project
    {
        #[cfg(target_os = "macos")]
        {
            let _ = std::process::Command::new("open")
                .arg("-R")
                .arg(&project.root)
                .spawn();
        }
        #[cfg(not(target_os = "macos"))]
        {
            log::info!(
                "Révéler dans le Finder n'est disponible que sur macOS ({})",
                project.root.display()
            );
        }
    }
    // Réponses à la modale de récupération après crash (Sprint 6).
    if actions.restore_autosave
        && let Some(path) = app.pending_autosave_recovery.take()
        && let Err(e) = app.restore_autosave(&path)
    {
        // Échec (fichier tronqué par le crash lui-même, par exemple) : la
        // modale reste et propose l'autosave précédente s'il y en a une
        // (roadmap post-audit UX v2 2026-09-04, 3.3) — avant, elle se
        // refermait sur l'erreur et le travail restait sur disque sans issue.
        match AppState::previous_autosave(&path) {
            Some(previous) => {
                log::error!(
                    "Restauration de l'autosave échouée : {e} — la sauvegarde précédente est proposée."
                );
                app.pending_autosave_recovery = Some(previous);
                editor.note_autosave_fallback();
            }
            None => log::error!(
                "Restauration de l'autosave échouée : {e} — aucune sauvegarde plus ancienne."
            ),
        }
    }
    if actions.dismiss_autosave_recovery
        && let Some(path) = app.pending_autosave_recovery.take()
    {
        // « Ignorer » mémorisé pour ce fichier (roadmap 3.3).
        editor.ignore_autosave(&path);
    }
    if let Some(path) = actions.import {
        app.import_gltf(&path);
    }
    if let Some(kind) = actions.add {
        app.add_object(kind);
    }
    if let Some(i) = actions.delete {
        app.delete_object(i);
    }
    if actions.duplicate {
        app.duplicate_selected();
    }
    if actions.frame_selected {
        app.frame_selected();
    }
    if actions.restart {
        *restart = true;
    }
    if let Some((url, name, class, room, objective)) = actions.connect_to_server {
        app.connect_to_server_as(&url, &name, class, &room, objective);
    }
    if actions.disconnect_from_server {
        app.disconnect_from_server();
    }
    // Serveur local (Sprint 7) : démarrer puis auto-connecter l'hôte
    // (7.4), avec les mêmes pseudo/classe/salon/mode que le bouton
    // « Se connecter » enverrait — sauf pseudo vide, auquel cas on
    // laisse l'utilisateur cliquer lui-même une fois renseigné.
    if actions.start_local_server {
        match editor.start_local_server() {
            Ok(addr) => {
                let url = format!("ws://{addr}");
                let (url, name, class, room, objective) = editor.multiplayer_connect_params(&url);
                if name.trim().is_empty() {
                    log::info!(
                        "Serveur local démarré sur {addr} — renseigne un pseudo puis \
                         clique ▶ Se connecter."
                    );
                } else {
                    app.connect_to_server_as(&url, &name, class, &room, objective);
                }
            }
            Err(e) => log::error!("Démarrage du serveur local échoué : {e}"),
        }
    }
    if actions.stop_local_server {
        editor.stop_local_server();
        // Le serveur auquel on était peut-être connecté vient de
        // disparaître : la connexion cliente doit suivre, pas rester
        // affichée comme active vers un process mort.
        app.disconnect_from_server();
    }
    if let Some((email, password)) = actions.firebase_sign_in {
        let settings = editor.settings();
        app.request_firebase_sign_in(
            settings.firebase_api_key.clone(),
            settings.firebase_database_url.clone(),
            email,
            password,
        );
    }
    if let Some((email, password)) = actions.firebase_sign_up {
        let settings = editor.settings();
        app.request_firebase_sign_up(
            settings.firebase_api_key.clone(),
            settings.firebase_database_url.clone(),
            email,
            password,
        );
    }
    if let Some((lobby_code, sender_name, text)) = actions.send_chat_message {
        let settings = editor.settings();
        app.request_send_chat_message(
            settings.firebase_api_key.clone(),
            settings.firebase_database_url.clone(),
            lobby_code,
            sender_name,
            text,
        );
    }
    if let Some(lobby_code) = actions.refresh_chat {
        let settings = editor.settings();
        app.request_refresh_chat(
            settings.firebase_api_key.clone(),
            settings.firebase_database_url.clone(),
            lobby_code,
        );
    }
    if actions.refresh_leaderboard {
        let settings = editor.settings();
        app.request_refresh_leaderboard(
            settings.firebase_api_key.clone(),
            settings.firebase_database_url.clone(),
            10,
        );
    }
    if actions.refresh_online_players {
        let settings = editor.settings();
        app.request_refresh_online_players(
            settings.firebase_api_key.clone(),
            settings.firebase_database_url.clone(),
        );
    }
    if actions.presence_heartbeat {
        let settings = editor.settings();
        app.request_presence_heartbeat(
            settings.firebase_api_key.clone(),
            settings.firebase_database_url.clone(),
        );
    }
    if actions.align_ground {
        app.align_to_ground();
    }
    if actions.reset_transform {
        app.reset_transform();
    }
    if let Some(scope) = actions.save_as_prefab {
        let result = app.save_selected_as_prefab(scope);
        if let Err(e) = &result {
            log::warn!("Création du prefab impossible : {e}");
        }
        editor.set_prefab_feedback(result);
    }
    if let Some(asset_id) = actions.instantiate_prefab {
        app.instantiate_prefab(&asset_id);
    }
    if actions.sync_prefab_instances {
        app.sync_prefab_instances();
    }
    if let Some((scope, name)) = actions.delete_prefab {
        // Échec remonté en toast (roadmap post-audit UX v2 2026-09-04, 3.7) —
        // avant, le booléen était ignoré et le prefab restait dans la liste
        // sans explication.
        if crate::assets::delete_prefab(&scope, &name) {
            log::info!("Prefab « {name} » supprimé.");
        } else {
            log::error!(
                "Suppression du prefab « {name} » impossible : fichier introuvable ou \
                 protégé en écriture."
            );
        }
    }
    if let Some(name) = actions.delete_group {
        app.delete_group(&name);
    }
    if actions.quit {
        app.request_quit();
    }
    // Réponses à la modale « modifications non sauvegardées ».
    if actions.quit_cancel {
        app.confirm_quit = false;
    }
    if actions.quit_discard {
        app.confirm_quit = false;
        app.should_quit = true;
    }
    if actions.quit_save {
        let had_target = app.save_target().is_some();
        app.save();
        // `save` ne baisse `scene_dirty` que sur succès : en cas d'échec
        // (disque plein, chemin illisible…), on reste ouvert plutôt que de
        // quitter en perdant la scène — l'erreur est visible dans la console.
        // Sans fichier lié, « Enregistrer sous… » s'ouvre à la frame suivante
        // et `confirm_quit` reste posé jusqu'à ce que `save_path` ait réussi.
        if !app.scene_dirty {
            app.confirm_quit = false;
            app.should_quit = true;
        } else if had_target {
            app.confirm_quit = false;
        }
    }
    if actions.launch_glb_viewer {
        crate::editor::launch_glb_viewer();
    }
    if actions.undo {
        app.undo();
    }
    if actions.redo {
        app.redo();
    }
    if actions.step_frame {
        app.request_step();
    }
    if let Some(cmd) = actions.console_command {
        let result = app.run_console_command(&cmd);
        // Cible non toastée (roadmap post-audit UX v2 2026-09-04, 6.2) : la
        // réponse se lit dans la Console, d'où la commande vient.
        log::info!(target: crate::editor::toasts::CONSOLE_TARGET, "> {cmd}\n{result}");
    }
    if let Some(clip) = actions.play_audio {
        app.play_audio(&clip);
    }
    if let Some(m) = actions.muted {
        app.set_muted(m);
    }
    if let Some(v) = actions.music_volume {
        app.set_music_volume(v);
    }
    if let Some(v) = actions.sfx_volume {
        app.set_sfx_volume(v);
    }
    if let Some(l) = actions.locale {
        app.set_locale(l);
    }
    if let Some(v) = actions.reduce_shake {
        app.set_reduce_shake(v);
    }
    if let Some(v) = actions.render_quality {
        app.set_render_quality(v);
    }
    if let Some(v) = actions.mouse_sensitivity {
        app.set_mouse_sensitivity(v);
    }
    if let Some(kb) = &actions.keyboard_bindings {
        app.set_keyboard_bindings(kb);
    }
    if let Some(down) = actions.move_in_list {
        app.move_selected_in_list(down);
    }
    if let Some((from, to)) = actions.reorder {
        app.reorder_object(from, to);
    }
    if actions.focus_selection {
        app.frame_selected();
    }
    // Ligne du contrôle qualité APK cliquée (roadmap 6.3) : sélectionner et
    // cadrer l'objet fautif.
    if let Some(i) = actions.focus_object
        && i < app.scene.objects.len()
    {
        app.select_single(i);
        app.frame_selected();
    }
    if let Some((idx, req)) = actions.ai_generate {
        app.request_ai_script(idx, req);
    }
    if let Some((req, replace)) = actions.ai_generate_scene {
        app.request_ai_scene(req, replace);
    }
    if actions.set_game_camera {
        app.set_game_camera();
    }
    if actions.clear_game_camera {
        app.clear_game_camera();
    }
    if let Some(max) = actions.optimize_textures {
        let n = app.optimize_textures(max);
        log::info!("Optimisation : {n} texture(s) réduite(s) à ≤ {max} px");
    }
    if let Some(max) = actions.limit_lights {
        app.limit_point_lights(max);
    }
    if actions.convert_textures_pot {
        let n = app.convert_textures_pot();
        log::info!("Convertisseur : {n} texture(s) en puissances de 2");
    }
    if actions.bake_lighting {
        let n = app.bake_lighting();
        log::info!("Bake lighting : {n} lumière(s) ponctuelle(s) figée(s) en émission");
    }
    if actions.perf_mode {
        let t = app.optimize_textures(1024);
        app.limit_point_lights(4);
        log::info!("Mode performance Android : {t} texture(s) réduite(s), ≤ 4 lumières");
    }
    if let Some(preset) = actions.apply_quality_preset {
        app.apply_quality_preset(preset);
        log::info!("Préset qualité appliqué : {preset:?}");
    }
    if actions.collect_assets {
        let n = app.collect_assets();
        log::info!("Assets rassemblés : {n} chemin(s) → asset://");
    }
    if actions.cut {
        app.cut_selected();
    }
    if actions.copy {
        app.copy_selected();
    }
    if actions.paste {
        app.paste();
    }
    if actions.select_all {
        app.select_all();
    }
    if actions.group {
        app.group_selected();
    }
    if actions.ungroup {
        app.ungroup_selected();
    }
    if let Some(axis) = actions.align_axis {
        app.align_selection_axis(axis);
    }
    if let Some(axis) = actions.distribute_axis {
        app.distribute_selection_axis(axis);
    }
    if actions.toggle_grid {
        app.show_grid = !app.show_grid;
    }
    if actions.toggle_snap {
        app.snap = !app.snap;
    }
    if let Some(view) = actions.set_debug_view {
        app.debug_view = view;
    }
}

/// Exécute un changement de scène (cf. `crate::editor::SceneSwitch`) — appelé
/// soit directement (scène non modifiée), soit après la réponse à la modale
/// « modifications non sauvegardées » (roadmap post-audit UX 2026-09-04, 1.5).
fn perform_scene_switch(
    app: &mut AppState,
    editor: &mut Editor,
    switch: crate::editor::SceneSwitch,
) {
    use crate::editor::{DemoKind, SceneSwitch};
    // Sortie propre de Play avant de remplacer la scène (roadmap post-audit
    // UX v2 2026-09-04, 3.4) : sinon le front de sortie détecté à la frame
    // suivante réécrivait les objets de l'ancienne scène par-dessus la nouvelle.
    app.stop_play();
    match switch {
        SceneSwitch::LoadDefault => {
            app.load(); // asynchrone : la scène est remplacée plus tard (cf. take_imported_dirty)
        }
        SceneSwitch::LoadPath(path) => app.load_from(&path),
        SceneSwitch::OpenProject(picked_path) => {
            // Accepte soit le manifeste (sélecteur générique « Ouvrir… »,
            // Sprint 3), soit directement le dossier racine du projet
            // (« Ouvrir un projet… », projets récents — Sprint 4).
            let picked = std::path::Path::new(&picked_path);
            let dir = if picked.file_name().and_then(|n| n.to_str())
                == Some(crate::project::MANIFEST_FILE)
            {
                picked.parent().unwrap_or(picked)
            } else {
                picked
            };
            // Thread de fond + « Ouverture de X… » (roadmap post-audit UX v2
            // 2026-09-04, 6.1) ; la suite (récents, ou modale d'erreur 3.8) est
            // traitée au retour par `take_project_open_outcome`, plus haut.
            app.open_project_async(dir);
        }
        SceneSwitch::CreateProject(req) => {
            match app.create_project(&req.location, &req.name, req.template) {
                Ok(root) => {
                    if let Some(project) = &app.current_project {
                        editor.note_recent_project(&project.name, &project.root);
                    }
                    log::info!("Projet créé dans {}", root.display());
                }
                Err(e) => {
                    let msg = format!(
                        "Le projet « {} » n'a pas pu être créé dans\n{}\n\n{e}",
                        req.name,
                        req.location.display()
                    );
                    log::error!("Création du projet échouée : {e}");
                    editor.set_open_error(msg);
                }
            }
        }
        SceneSwitch::NewScene => app.new_scene(),
        SceneSwitch::Demo(kind) => match kind {
            DemoKind::Mobile => app.load_mobile_demo(),
            DemoKind::Gameplay => app.load_gameplay_demo(),
            DemoKind::Controller => app.load_controller_demo(),
            DemoKind::Tower => app.load_tower_demo(),
            DemoKind::TempleRun => app.load_temple_run_demo(),
            DemoKind::Components => app.load_components_demo(),
            DemoKind::Carillon => app.load_carillon_demo(),
            DemoKind::Crowd => app.load_crowd_demo(),
            DemoKind::AiDuel => app.load_zombies_demo(),
            DemoKind::Mmorpg => app.load_mmorpg_demo(),
            DemoKind::Roguelike => app.load_roguelike_demo(),
            DemoKind::Brawl => app.load_brawl_demo(),
            DemoKind::Boss => app.load_boss_demo(),
            DemoKind::Escorte => app.load_escorte_demo(),
            DemoKind::Survie => app.load_survie_demo(),
            DemoKind::Reeducation => app.load_reeducation_demo(),
            DemoKind::Riviere => app.load_riviere_demo(),
        },
    }
}
